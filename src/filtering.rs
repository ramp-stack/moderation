use air::{Id, Name};
use prism::hardware::{Data, Hardware, ModelLoader};
use ptsd::Watch;
use tokio::sync::oneshot;

use std::{
    cell::RefCell, collections::{HashMap, HashSet, VecDeque}, fmt::{self, Debug},
    future::Future, pin::Pin, rc::Rc, sync::{Arc, Mutex, Weak}, task::Poll, time::Duration,
};

use crate::models::{MediaModel, MediaModels, ScanMedia};

pub type MediaCheck = Pin<Box<dyn Future<Output = bool>>>;
pub type MediaPreparation = Pin<Box<dyn Future<Output = PreparedMediaCheck>>>;

#[derive(Clone, Debug, Default)]
pub struct MediaProgressSnapshot {
    pub source: Option<Arc<media::Video>>,
    pub approved: Duration,
    pub complete: bool,
    pub flagged: bool,
    pub failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaState {Visible, Checking, Covered}

pub enum PreparedMediaCheck {
    Ready(bool),
    Scan(MediaCheck),
    Progressive {check: MediaCheck, progress: MediaProgress},
}

/// A shared, local review of one immutable media source. Approval is a contiguous
/// prefix of complete frames; a renderer must never play beyond that prefix.
#[derive(Clone, Debug, Default)]
pub struct MediaProgress {
    state: Arc<Mutex<MediaProgressState>>,
    observed: u64,
}

impl PartialEq for MediaProgress {
    fn eq(&self, other: &MediaProgress) -> bool {Arc::ptr_eq(&self.state, &other.state)}
}
impl Eq for MediaProgress {}

impl MediaProgress {
    pub fn new() -> MediaProgress {
        MediaProgress {state: Arc::new(Mutex::new(MediaProgressState::default())), observed: 0}
    }
    pub fn same(&self, other: &MediaProgress) -> bool {Arc::ptr_eq(&self.state, &other.state)}
    pub fn downgrade(&self) -> MediaProgressWeak {MediaProgressWeak(Arc::downgrade(&self.state))}
    pub fn snapshot(&self) -> MediaProgressSnapshot {self.state.lock().unwrap().snapshot.clone()}
    pub fn set_source(&self, source: Arc<media::Video>) {
        self.update(move |state| {
            if state.source.is_some() || state.complete || state.failed {return false;}
            state.source = Some(source);
            true
        });
    }
    pub fn approve(&self, until: Duration) {
        self.update(|state| {
            let Some(source) = &state.source else {return false;};
            let until = until.min(source.duration());
            if state.complete || state.failed || until <= state.approved {return false;}
            state.approved = until;
            true
        });
    }
    pub fn finish(&self, flagged: bool) {
        self.update(|state| {
            // A positive finding always wins, including after a playback error.
            // An interrupted review cannot later become clear by accident.
            if state.flagged || (!flagged && (state.complete || state.failed)) {return false;}
            state.complete = true;
            state.flagged = flagged;
            state.failed = false;
            if !flagged && let Some(source) = &state.source {state.approved = source.duration();}
            true
        });
    }
    pub fn fail(&self) {
        self.update(|state| {
            if state.complete || state.failed {return false;}
            state.failed = true;
            true
        });
    }
    pub async fn next(&mut self) -> MediaProgressSnapshot {
        let waiter = Arc::new(MediaProgressWaiter(Mutex::new(None)));
        let mut registered = false;
        std::future::poll_fn(|cx| {
            let mut state = self.state.lock().unwrap();
            if self.observed != state.revision {
                self.observed = state.revision;
                return std::task::Poll::Ready(state.snapshot.clone());
            }
            *waiter.0.lock().unwrap() = Some(cx.waker().clone());
            if !registered {
                state.waiters.retain(|waiter| waiter.strong_count() > 0);
                state.waiters.push(Arc::downgrade(&waiter));
                registered = true;
            }
            std::task::Poll::Pending
        }).await
    }
    pub fn update(&self, change: impl FnOnce(&mut MediaProgressSnapshot) -> bool) {
        let waiters = {
            let mut state = self.state.lock().unwrap();
            if !change(&mut state.snapshot) {return;}
            state.revision = state.revision.wrapping_add(1);
            std::mem::take(&mut state.waiters)
        };
        for waiter in waiters.into_iter().filter_map(|waiter| waiter.upgrade()) {
            if let Some(waker) = waiter.0.lock().unwrap().take() {waker.wake();}
        }
    }
}

/// The completed review cache may refer to progress without retaining decoded media.
#[derive(Clone, Debug)]
pub struct MediaProgressWeak(Weak<Mutex<MediaProgressState>>);
impl MediaProgressWeak {
    pub fn upgrade(&self) -> Option<MediaProgress> {
        self.0.upgrade().map(|state| MediaProgress {state, observed: 0})
    }
}

#[derive(Clone, Debug)]
pub struct MediaChecks {
    state: Rc<RefCell<MediaChecksState>>,
    changes: Watch<()>,
    filter: Option<LocalFilter>,
}

impl MediaChecks {
    pub fn new(filter: Option<LocalFilter>) -> Self {
        let state = Rc::new(RefCell::new(MediaChecksState::default()));
        let changes = state.borrow().changed.clone();
        MediaChecks {state, changes, filter}
    }

    pub fn subscribe(&self) -> MediaChecks {
        let mut changes = self.state.borrow().changed.clone();
        changes.value();
        MediaChecks {
            state: self.state.clone(), changes,
            filter: self.filter.clone(),
        }
    }

    pub fn notify(&self) {
        self.state.borrow_mut().changed.set(());
    }

    pub fn state(
        &self, me: Name, id: Id, complete: bool,
        prepare: impl FnOnce(&LocalFilter) -> MediaPreparation,
    ) -> MediaState {
        if self.state.borrow().revealed.contains(&(me, id)) {return MediaState::Visible;}
        let key = (me, id, complete);
        {
            let mut state = self.state.borrow_mut();
            let released: Vec<_> = state.progress.iter()
                .filter(|(_, entry)| entry.weak.upgrade().is_none())
                .map(|(key, _)| *key).collect();
            for key in released {
                state.progress.remove(&key);
                // Reopening an animation rehydrates its exact checked source
                // from the app's persistent verdict cache. Failed reviews retry;
                // neither can fall through to unchecked URL playback.
                if state.checked.get(&key) != Some(&MediaState::Covered) {
                    state.checked.remove(&key);
                }
            }
        }
        if let Some(state) = self.state.borrow().checked.get(&key) {return *state;}
        let preparation = self.filter.as_ref().map(prepare);
        let status = if preparation.is_some() {MediaState::Checking} else {MediaState::Visible};
        {
            let mut state = self.state.borrow_mut();
            state.checked.insert(key, status);
            if let Some(preparation) = preparation {
                state.reviews.push_back(MediaReview {
                    key, preparation: Some(preparation), check: None,
                    preparing: false, requested: false,
                });
            }
        }
        self.notify();
        status
    }

    pub fn result(complete: bool, flagged: bool) -> MediaState {
        if flagged {MediaState::Covered}
        else if complete {MediaState::Visible}
        // A clean poster is not approval to play an unseen video.
        // The clip watcher starts its full check when bytes arrive.
        else {MediaState::Checking}
    }

    pub fn progress(&self, me: Name, id: Id, complete: bool) -> Option<MediaProgress> {
        self.state.borrow_mut().progress.get_mut(&(me, id, complete))?.claim()
    }

    pub fn request(&self, me: Name, messages: impl Iterator<Item = Id>) {
        let mut changed = false;
        {
            let mut state = self.state.borrow_mut();
            for id in messages {
                for review in &mut state.reviews {
                    if review.key.0 == me && review.key.1 == id && !review.requested {
                        review.requested = true;
                        changed = true;
                    }
                }
            }
        }
        // A redraw of an already requested picture must not cause another update.
        if changed {self.notify();}
    }

    pub fn reveal(&self, me: Name, id: Id) {
        let changed = self.state.borrow_mut().revealed.insert((me, id));
        if changed {self.notify();}
    }
}

impl Default for MediaChecks {
    fn default() -> Self {
        let state = Rc::new(RefCell::new(MediaChecksState::default()));
        let changes = state.borrow().changed.clone();
        MediaChecks {state, changes, filter: None}
    }
}

impl MediaChecks {
    pub async fn next(&mut self) {
        let mut changed = std::pin::pin!(self.changes.next());
        std::future::poll_fn(|ctx| {
            if changed.as_mut().poll(ctx).is_ready() {return Poll::Ready(());}
            let mut state = self.state.borrow_mut();
            if state.active.is_none()
                && let Some(index) = state.reviews.iter()
                    .rposition(|review| review.requested && review.check.is_some()) {
                state.active = state.reviews.remove(index);
                for review in &mut state.reviews {review.requested = false;}
            }
            for review in &mut state.reviews {
                if (review.requested || review.preparing)
                    && let Some(preparation) = &mut review.preparation {
                    review.preparing = true;
                    if let Poll::Ready(prepared) = preparation.as_mut().poll(ctx) {
                        let key = review.key;
                        drop(state);
                        self.state.borrow_mut().prepared(key, prepared);
                        return Poll::Ready(());
                    }
                }
            }
            if let Some(review) = &mut state.active
                && let Some(check) = &mut review.check
                && let Poll::Ready(flagged) = check.as_mut().poll(ctx) {
                let key = review.key;
                drop(state);
                self.state.borrow_mut().complete(key, flagged);
                return Poll::Ready(());
            }
            Poll::Pending
        }).await;
    }

    pub fn observe(&mut self) {self.changes.value();}
}

struct MediaReview {
    key: (Name, Id, bool),
    preparation: Option<MediaPreparation>,
    check: Option<MediaCheck>,
    preparing: bool,
    requested: bool,
}


impl Debug for MediaReview {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("MediaReview").field("key", &self.key).finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct MediaProgressEntry {
    unclaimed: Option<MediaProgress>,
    weak: MediaProgressWeak,
}

impl MediaProgressEntry {
    pub fn new(progress: MediaProgress) -> Self {
        MediaProgressEntry {weak: progress.downgrade(), unclaimed: Some(progress)}
    }

    pub fn claim(&mut self) -> Option<MediaProgress> {
        let progress = self.weak.upgrade();
        self.unclaimed = None;
        progress
    }

}

#[derive(Debug)]
struct MediaChecksState {
    revealed: HashSet<(Name, Id)>,
    checked: HashMap<(Name, Id, bool), MediaState>,
    progress: HashMap<(Name, Id, bool), MediaProgressEntry>,
    reviews: VecDeque<MediaReview>,
    active: Option<MediaReview>,
    changed: Watch<()>,
}

impl MediaChecksState {
    pub fn prepared(&mut self, key: (Name, Id, bool), prepared: PreparedMediaCheck) {
        let Some(index) = self.reviews.iter().position(|review| review.key == key) else {return;};
        let check = match prepared {
            PreparedMediaCheck::Ready(flagged) => {
                self.reviews.remove(index);
                self.checked.insert(key, MediaChecks::result(key.2, flagged));
                self.changed.set(());
                return;
            }
            PreparedMediaCheck::Scan(check) => check,
            PreparedMediaCheck::Progressive {check, progress} => {
                self.progress.insert(key, MediaProgressEntry::new(progress));
                check
            }
        };
        let review = &mut self.reviews[index];
        review.preparation = None;
        review.preparing = false;
        review.check = Some(check);
        self.changed.set(());
    }

    pub fn complete(&mut self, key: (Name, Id, bool), flagged: bool) {
        self.active = None;
        let progress = self.progress.get(&key).and_then(|entry| entry.weak.upgrade());
        let failed = progress.as_ref().is_some_and(|progress| progress.snapshot().failed);
        let result = if failed && !flagged {MediaState::Checking}
            else {MediaChecks::result(key.2, flagged)};
        if flagged {self.progress.remove(&key);}
        self.checked.insert(key, result);
        for review in &mut self.reviews {review.requested = false;}
        self.changed.set(());
    }
}

impl Default for MediaChecksState {
    fn default() -> Self {
        MediaChecksState {
            revealed: HashSet::new(), checked: HashMap::new(),
            progress: HashMap::new(), reviews: VecDeque::new(), active: None,
            changed: Watch::shared(()),
        }
    }
}

#[derive(Clone)]
pub struct LocalFilter {
    cache_namespace: Arc<str>,
    model: Arc<Mutex<Option<MediaModels>>>,
    results: Arc<Mutex<HashMap<String, bool>>>,
    progress: Arc<Mutex<HashMap<String, MediaProgressWeak>>>,
    loader: Option<ModelLoader>,
}

impl fmt::Debug for LocalFilter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("LocalFilter")
    }
}

impl LocalFilter {
    pub fn new(hardware: &Hardware, cache_namespace: impl Into<String>) -> Self {
        let filter = LocalFilter {
            cache_namespace: Arc::from(cache_namespace.into()),
            model: Arc::default(), results: Arc::default(), progress: Arc::default(),
            loader: hardware.model_loader(),
        };
        if filter.loader.is_some() {
            let warm = filter.clone();
            std::thread::spawn(move || warm.warm());
        }
        filter
    }

    pub fn warm(&self) {
        self.model.lock().unwrap().get_or_insert_with(|| MediaModels::load(
            self.loader.as_ref().map(|loader| move |source: &str, files| {
                let model = loader.load(source, files).unwrap();
                MediaModel::Native(Box::new(move |shape, values| {
                    model.predict("image", shape, values, "scores")
                }))
            }),
        ));
    }

    pub fn prepare(
        &self, prepared: Pin<Box<dyn Future<Output = ScanMedia>>>, hardware: Hardware,
    ) -> MediaPreparation {
        let filter = self.clone();
        Box::pin(async move {
            let prepared = prepared.await;
            let namespace = filter.cache_namespace.clone();
            let (sender, receiver) = oneshot::channel();
            std::thread::spawn(move || {
                let key = prepared.cache_key(&namespace);
                let _ = sender.send((key, prepared));
            });
            let (key, prepared) = receiver.await.unwrap();
            if let Some(flagged) = filter.cached(&key, &hardware) {
                if !flagged && prepared.animated() {
                    let progress = MediaProgress::new();
                    let (sender, receiver) = oneshot::channel();
                    std::thread::spawn(move || {let _ = sender.send(prepared.video());});
                    progress.set_source(Arc::new(receiver.await.unwrap().unwrap()));
                    progress.finish(false);
                    return PreparedMediaCheck::Progressive {check: Box::pin(async {false}), progress};
                }
                return PreparedMediaCheck::Ready(flagged);
            }
            let progress = prepared.animated().then(|| filter.progress(&key));
            let checking = progress.clone();
            let check = Box::pin(async move {
                if let Some(flagged) = filter.cached(&key, &hardware) {
                    if let Some(progress) = checking {progress.finish(flagged);}
                    return flagged;
                }
                let worker = filter.clone();
                let (sender, receiver) = oneshot::channel();
                std::thread::spawn(move || {
                    worker.warm();
                    let result = prepared.check(worker.model.lock().unwrap().as_ref().unwrap(), |source, end| {
                        if let Some(progress) = &checking {
                            progress.set_source(source);
                            progress.approve(end);
                        }
                    });
                    if let Some(progress) = checking {
                        match &result {Ok(flagged) => progress.finish(*flagged), Err(_) => progress.fail()}
                    }
                    let _ = sender.send(result);
                });
                let flagged = receiver.await.unwrap().unwrap();
                filter.remember(&key, flagged);
                hardware.set_cache(&key, &Data::Text(flagged.to_string())).unwrap();
                flagged
            });
            match progress {
                Some(progress) => PreparedMediaCheck::Progressive {check, progress},
                None => PreparedMediaCheck::Scan(check),
            }
        })
    }

    pub fn cached(&self, key: &str, hardware: &Hardware) -> Option<bool> {
        if let Some(flagged) = self.results.lock().unwrap().get(key) {return Some(*flagged);}
        let flagged = String::try_from(hardware.get_cache(key)?).unwrap().parse::<bool>().unwrap();
        self.remember(key, flagged);
        Some(flagged)
    }

    pub fn remember(&self, key: &str, flagged: bool) {
        let mut results = self.results.lock().unwrap();
        if results.len() >= 1_024 {results.clear();}
        results.insert(key.to_owned(), flagged);
    }

    pub fn progress(&self, key: &str) -> MediaProgress {
        let mut progress = self.progress.lock().unwrap();
        progress.retain(|_, handle| handle.upgrade().is_some());
        if let Some(current) = progress.get(key).and_then(MediaProgressWeak::upgrade) {
            if !current.snapshot().failed {return current;}
        }
        let current = MediaProgress::new();
        progress.insert(key.to_owned(), current.downgrade());
        current
    }
}

#[derive(Debug, Default)]
struct MediaProgressState {
    snapshot: MediaProgressSnapshot,
    revision: u64,
    waiters: Vec<Weak<MediaProgressWaiter>>,
}
#[derive(Debug)]
struct MediaProgressWaiter(Mutex<Option<std::task::Waker>>);


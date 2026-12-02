use air::Id;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, RgbaImage};
use media::Media;
use rustrict::{Censor, Type};
use serde::{Deserialize, Serialize};
use std::{io::Cursor, time::{Duration, Instant}};
use tract_onnx::prelude::*;

use crate::contracts::{ModerationScope, ReportedContent, ReportedMediaKind, UserReport};

/// A screening result for submitted copies, not proof of the claimed sender or
/// a ban decision. The service never obtains a conversation's shared channel.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewSummary {
    pub items: Vec<ItemReview>,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ItemReview {
    pub message: Id,
    pub verdict: ReviewVerdict,
    pub complete: bool,
    pub frames_checked: usize,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {Flagged, NoFlag, Incomplete}

impl ReviewSummary {
    pub fn incomplete(reason: impl Into<String>) -> Self {
        Self {items: Vec::new(), note: format!("Automated review incomplete: {}", reason.into())}
    }

    pub fn description(&self) -> String {
        let mut lines = vec![
            "Automated review of explicitly selected evidence".to_string(),
            self.note.clone(),
        ];
        for item in &self.items {
            let verdict = match item.verdict {
                ReviewVerdict::Flagged => "Flagged for human review",
                ReviewVerdict::NoFlag => "No classifier flag",
                ReviewVerdict::Incomplete => "Review incomplete",
            };
            lines.push(format!("Message {}: {verdict}; scan complete={}; frames checked={}. {}",
                item.message, item.complete, item.frames_checked, item.detail));
        }
        lines.push("Evidence is a reporter-supplied copy. Its claimed sender, context, and original authorship are not independently verified. A classifier result does not establish a violation or authorize a ban.".into());
        lines.push("Screening covers English-focused abusive/explicit language and sexual imagery. It does not classify audio/speech or text within images, and can miss content or flag it incorrectly.".into());
        lines.join("\n")
    }
}

/// Called only for an explicit UserReport, on the service's blocking worker.
/// There is no HTTP client, URL fetch, AIR reader, or normal-message input here.
#[derive(Default)]
pub struct ReportReviewer {
    model: Option<TypedRunnableModel<TypedModel>>,
}

impl ReportReviewer {
    pub fn review<S: ModerationScope>(&mut self, report: &UserReport<S>) -> ReviewSummary {
        if let Err(reason) = report.submission.validate_evidence() {
            return ReviewSummary::incomplete(reason);
        }
        if report.submission.evidence.is_empty() {
            return ReviewSummary::incomplete("No message or media evidence was selected. The reporter's explanation requires human review.");
        }
        let started = Instant::now();
        let mut total_frames = 0;
        let mut items = Vec::with_capacity(report.submission.evidence.len());
        for message in &report.submission.evidence {
            let mut scan = Scan {started, total_frames: &mut total_frames, frames: 0,
                flagged: false, explicit: 0.0, suggestive: 0.0};
            let result = match &message.content {
                ReportedContent::Text(text) => Self::text(text, &mut scan),
                ReportedContent::Media(media) => {
                    if self.model.is_none() {
                        match Self::load_model() {
                            Ok(model) => self.model = Some(model),
                            Err(reason) => {
                                items.push(ItemReview {message: message.id, verdict: ReviewVerdict::Incomplete,
                                    complete: false, frames_checked: 0, detail: reason});
                                continue;
                            }
                        }
                    }
                    self.model.as_ref().ok_or_else(Self::unreadable).and_then(|model| {
                        Self::encoded(model, &media.kind, &media.bytes, &mut scan)
                    })
                }
            };
            let complete = result.is_ok();
            let verdict = if scan.flagged {ReviewVerdict::Flagged}
                else if complete {ReviewVerdict::NoFlag} else {ReviewVerdict::Incomplete};
            let mut detail = match &message.content {
                ReportedContent::Text(_) if scan.flagged => "The text classifier found potentially abusive or sexually explicit language.".to_string(),
                ReportedContent::Text(_) => "The text classifier did not flag this text; context and other languages still require human review.".to_string(),
                ReportedContent::Media(_) if scan.frames > 0 => format!(
                    "Highest sexual-imagery score: {:.1}%; highest suggestive-imagery score: {:.1}%. These are model scores, not certainty of a violation.",
                    scan.explicit * 100.0, scan.suggestive * 100.0),
                ReportedContent::Media(_) => "No visual frame was successfully classified.".to_string(),
            };
            if let Err(reason) = result {detail.push_str(&format!(" Incomplete: {reason}"));}
            items.push(ItemReview {message: message.id, verdict, complete,
                frames_checked: scan.frames, detail});
        }
        ReviewSummary {items, note: "Only the selected message text and attached media bytes were screened. No other conversation content was requested; the reporter's reason/details were not treated as evidence authored by the reported person.".into()}
    }

    fn text(text: &str, scan: &mut Scan<'_>) -> Result<(), String> {
        scan.next()?;
        if text.len() > 128 * 1024 {return Err("The selected text exceeds the review limit.".into());}
        let analysis = Censor::from_str(text).analyze();
        let prohibited = ((Type::OFFENSIVE | Type::SEXUAL | Type::MEAN) & Type::SEVERE)
            | (Type::SEXUAL & Type::MODERATE);
        scan.flagged = analysis.is(prohibited);
        scan.next()
    }

    fn load_model() -> Result<TypedRunnableModel<TypedModel>, String> {
        // The same pinned MobileNet model and normalization used on-device.
        // Provenance, digest and licenses are in moderation/model-NOTICE.txt.
        let bytes = crate::models::Models::sexual_onnx();
        tract_onnx::onnx().model_for_read(&mut Cursor::new(bytes))
            .and_then(|model| model.with_input_fact(0, f32::fact([1, 224, 224, 3]).into()))
            .and_then(|model| model.into_optimized())
            .and_then(|model| model.into_runnable())
            .map_err(|_| "The bundled media classifier could not be loaded; manual review is required.".into())
    }

    fn encoded(model: &TypedRunnableModel<TypedModel>, kind: &ReportedMediaKind,
        bytes: &[u8], scan: &mut Scan<'_>) -> Result<(), String> {
        scan.next()?;
        if bytes.is_empty() {return Err(Self::unreadable());}
        let is_gif = bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a");
        let is_mp4 = bytes.get(4..8) == Some(b"ftyp");
        match kind {
            ReportedMediaKind::Video if is_mp4 => Self::video(model, bytes, scan),
            ReportedMediaKind::Video => Err("The reported video is not a supported MP4 file.".into()),
            ReportedMediaKind::Gif if is_mp4 => Self::video(model, bytes, scan),
            ReportedMediaKind::Gif if is_gif => Self::gif(model, bytes, scan),
            ReportedMediaKind::Gif => Err("The reported GIF format is unsupported.".into()),
            ReportedMediaKind::Sticker if is_gif => Self::gif(model, bytes, scan),
            ReportedMediaKind::Photo | ReportedMediaKind::Sticker => Self::still(model, bytes, scan),
        }
    }

    fn still(model: &TypedRunnableModel<TypedModel>, bytes: &[u8], scan: &mut Scan<'_>) -> Result<(), String> {
        let pixels = match image::guess_format(bytes).map_err(|_| Self::unreadable())? {
            image::ImageFormat::Jpeg => Self::decode(image::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes))
                .map_err(|_| Self::unreadable())?)?,
            image::ImageFormat::Png => {
                let decoder = image::codecs::png::PngDecoder::new(Cursor::new(bytes))
                    .map_err(|_| Self::unreadable())?;
                if decoder.is_apng().map_err(|_| Self::unreadable())? {
                    return Err("Animated PNG needs manual review; only its first frame would be available to this classifier.".into());
                }
                Self::decode(decoder)?
            }
            image::ImageFormat::WebP => {
                let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
                    .map_err(|_| Self::unreadable())?;
                if decoder.has_animation() {
                    return Err("Animated WebP needs manual review; only its first frame would be available to this classifier.".into());
                }
                Self::decode(decoder)?
            }
            _ => return Err("This image format requires manual review.".into()),
        };
        Self::pixels(model, &pixels, scan)
    }

    fn decode(mut decoder: impl ImageDecoder) -> Result<RgbaImage, String> {
        let (width, height) = decoder.dimensions();
        Self::dimensions(width, height)?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(96 * 1024 * 1024);
        decoder.set_limits(limits).map_err(|_| Self::unreadable())?;
        DynamicImage::from_decoder(decoder).map(|image| image.into_rgba8())
            .map_err(|_| Self::unreadable())
    }

    fn pixels(model: &TypedRunnableModel<TypedModel>, pixels: &RgbaImage, scan: &mut Scan<'_>) -> Result<(), String> {
        Self::dimensions(pixels.width(), pixels.height())?;
        scan.frame()?;
        let resized = image::imageops::resize(pixels, 224, 224, image::imageops::FilterType::Triangle);
        let transparent = resized.pixels().any(|pixel| pixel[3] != 255);
        for background in [0.0, 255.0].into_iter().take(if transparent {2} else {1}) {
            scan.next()?;
            let input: Tensor = tract_ndarray::Array4::from_shape_fn((1, 224, 224, 3), |(_, y, x, channel)| {
                let pixel = resized[(x as u32, y as u32)];
                let alpha = pixel[3] as f32 / 255.0;
                (pixel[channel] as f32 * alpha + background * (1.0 - alpha)) / 255.0
            }).into();
            let output = model.run(tvec!(input.into())).map_err(|_| Self::unreadable())?;
            let values = output.first().ok_or_else(Self::unreadable)?
                .to_array_view::<f32>().map_err(|_| Self::unreadable())?;
            let scores: Vec<_> = values.iter().copied().collect();
            if scores.len() != 5 || scores.iter().any(|score| !score.is_finite() || !(0.0..=1.0).contains(score)) {
                return Err(Self::unreadable());
            }
            // [drawing, hentai, neutral, pornography, sexually suggestive]
            scan.explicit = scan.explicit.max(scores[1] + scores[3]);
            scan.suggestive = scan.suggestive.max(scores[4]);
            scan.flagged |= scores[1] + scores[3] >= 0.60 || scores[4] >= 0.85;
        }
        scan.frames += 1;
        // A flag does not stop the scan: inspect the remainder or mark incomplete.
        scan.next()
    }

    fn gif(model: &TypedRunnableModel<TypedModel>, bytes: &[u8], scan: &mut Scan<'_>) -> Result<(), String> {
        let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))
            .map_err(|_| Self::unreadable())?;
        let (width, height) = decoder.dimensions();
        Self::dimensions(width, height)?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(96 * 1024 * 1024);
        decoder.set_limits(limits).map_err(|_| Self::unreadable())?;
        let mut count = 0;
        for frame in decoder.into_frames() {
            scan.next()?;
            let frame = frame.map_err(|_| Self::unreadable())?;
            Self::pixels(model, frame.buffer(), scan)?;
            count += 1;
        }
        if count == 0 {return Err(Self::unreadable());}
        scan.next()
    }

    fn video(model: &TypedRunnableModel<TypedModel>, bytes: &[u8], scan: &mut Scan<'_>) -> Result<(), String> {
        let media = Media::read(Cursor::new(bytes.to_vec())).map_err(|_| Self::unreadable())?;
        let (width, height) = media.video.dimensions().ok_or_else(Self::unreadable)?;
        Self::dimensions(width, height)?;
        let duration = media.video.duration();
        if duration.is_zero() {return Err(Self::unreadable());}
        if duration > Duration::from_secs(120) {return Err("Video exceeds the 120-second automated review limit.".into());}
        let mut cursor = media.video.cursor();
        let mut position = Duration::ZERO;
        while position < duration {
            scan.next()?;
            cursor.seek(position);
            let frame = cursor.video().ok_or_else(Self::unreadable)?;
            if frame.corrupted || frame.duration.is_zero() {return Err(Self::unreadable());}
            let end = frame.timestamp.checked_add(frame.duration).ok_or_else(Self::unreadable)?;
            if end <= position {return Err(Self::unreadable());}
            let (width, height) = frame.image.dimensions;
            Self::dimensions(width, height)?;
            let pixels = RgbaImage::from_raw(width, height, frame.image.as_ref().to_vec())
                .ok_or_else(Self::unreadable)?;
            Self::pixels(model, &pixels, scan)?;
            position = end;
        }
        scan.next()
    }

    fn dimensions(width: u32, height: u32) -> Result<(), String> {
        if width == 0 || height == 0 {return Err(Self::unreadable());}
        if u64::from(width) * u64::from(height) > 20_000_000 {
            return Err("Visual dimensions exceed the automated review limit.".into());
        }
        Ok(())
    }

    fn unreadable() -> String {"The submitted media could not be fully decoded or classified.".into()}
}

struct Scan<'a> {
    started: Instant,
    total_frames: &'a mut usize,
    frames: usize,
    flagged: bool,
    explicit: f32,
    suggestive: f32,
}

impl Scan<'_> {
    fn next(&self) -> Result<(), String> {
        if self.started.elapsed() > Duration::from_secs(60) {
            Err("The report exceeded the automated review time budget; unscanned content requires manual review.".into())
        } else {Ok(())}
    }

    fn frame(&mut self) -> Result<(), String> {
        self.next()?;
        if *self.total_frames >= 1_800 {
            return Err("The report exceeded the 1,800-frame review limit; remaining frames require manual review.".into());
        }
        *self.total_frames += 1;
        Ok(())
    }
}

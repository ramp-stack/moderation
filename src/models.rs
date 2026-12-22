#[cfg(feature = "media-models")]
use air::Id;
#[cfg(feature = "media-models")]
use image::RgbaImage;
#[cfg(feature = "media-models")]
use media::{Image, Media, Video};
#[cfg(feature = "media-models")]
use tract_onnx::prelude::*;

#[cfg(feature = "media-models")]
use std::{collections::HashSet, io::Cursor, sync::Arc, time::{Duration, Instant}};

/// Pinned classifier assets shared by on-device checks and reported-evidence review.
pub struct Models;

impl Models {
    pub fn sexual_onnx() -> &'static [u8] {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/moderation/model.onnx"))
    }

    #[cfg(feature = "media-models")]
    pub fn gore_onnx() -> &'static [u8] {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/moderation/gore.onnx"))
    }

    #[cfg(feature = "media-models")]
    pub fn fingerprints() -> &'static str {
        include_str!(concat!(env!("OUT_DIR"), "/media-models.sha256"))
    }

    #[cfg(feature = "media-models")]
    pub fn native_sexual_files() -> Vec<(String, Arc<[u8]>)> {
        let directory = include_dir::include_dir!("$CARGO_MANIFEST_DIR/moderation/sexual.mlpackage");
        Models::files(&directory)
    }

    #[cfg(feature = "media-models")]
    pub fn native_gore_files() -> Vec<(String, Arc<[u8]>)> {
        let directory = include_dir::include_dir!("$CARGO_MANIFEST_DIR/moderation/gore.mlpackage");
        Models::files(&directory)
    }

    #[cfg(feature = "media-models")]
    fn files(directory: &include_dir::Dir<'_>) -> Vec<(String, Arc<[u8]>)> {
        let mut files = directory.files().map(|file| {
            (file.path().to_string_lossy().into_owned(), Arc::from(file.contents()))
        }).collect::<Vec<_>>();
        for directory in directory.dirs() {files.extend(Models::files(directory));}
        files
    }
}

#[cfg(feature = "media-models")]
pub struct MediaModels {
    sexual: MediaModel,
    gore: MediaModel,
}

#[cfg(feature = "media-models")]
impl MediaModels {
    pub fn load(loader: Option<impl Fn(&str, Vec<(String, Arc<[u8]>)>) -> MediaModel>) -> MediaModels {
        if let Some(loader) = loader {
            let models = MediaModels {
                sexual: loader("sexual.mlpackage", Models::native_sexual_files()),
                gore: loader("gore.mlpackage", Models::native_gore_files()),
            };
            models.sexual.run(&[1, 224, 224, 3], &vec![0.5; 224 * 224 * 3]).unwrap();
            models.gore.run(&[1, 3, 224, 224], &vec![127.5; 224 * 224 * 3]).unwrap();
            return models;
        }
        MediaModels {
            sexual: MediaModel::Cpu(Box::new(MediaModels::load_sexual_model())),
            gore: MediaModel::Cpu(Box::new(MediaModels::load_gore_model())),
        }
    }

    pub fn unreadable() -> String {
        "This media could not be fully checked. Try another file or remove it before sending.".into()
    }

    fn load_sexual_model() -> TypedRunnableModel<TypedModel> {
        tract_onnx::onnx().model_for_read(&mut Cursor::new(Models::sexual_onnx()))
            .and_then(|model| model.with_input_fact(0, f32::fact([1, 224, 224, 3]).into()))
            .and_then(|model| model.into_optimized())
            .and_then(|model| model.into_runnable())
            .unwrap()
    }

    fn load_gore_model() -> TypedRunnableModel<TypedModel> {
        tract_onnx::onnx().model_for_read(&mut Cursor::new(Models::gore_onnx()))
            .and_then(|model| {
                let values = SymbolValues::default().with(&model.symbols.sym("batch_size"), 1);
                model.into_typed()?.concretize_dims(&values)
            })
            .and_then(|model| model.into_optimized())
            .and_then(|model| model.into_runnable())
            .unwrap()
    }

    fn check_image(&self, image: &Image, budget: &mut ScanBudget) -> Result<bool, String> {
        let (width, height) = image.dimensions;
        MediaModels::dimensions(width, height)?;
        self.check_pixels(&RgbaImage::from_raw(width, height, image.as_ref().to_vec())
            .ok_or_else(MediaModels::unreadable)?, budget)
    }

    fn check_pixels(&self, pixels: &RgbaImage, budget: &mut ScanBudget) -> Result<bool, String> {
        budget.frame()?;
        let scale = 224.0 / f64::from(pixels.width().max(pixels.height()));
        let scaled = image::imageops::resize(
            pixels, (f64::from(pixels.width()) * scale).round().max(1.0) as u32,
            (f64::from(pixels.height()) * scale).round().max(1.0) as u32,
            image::imageops::FilterType::Triangle,
        );
        let mut resized = RgbaImage::from_pixel(224, 224, image::Rgba([127, 127, 127, 255]));
        image::imageops::replace(
            &mut resized, &scaled, i64::from((224 - scaled.width()) / 2),
            i64::from((224 - scaled.height()) / 2),
        );
        if !budget.seen.insert(Id::hash(resized.as_raw())) {return Ok(false);}
        let transparent = resized.pixels().any(|pixel| pixel[3] != 255);
        for background in [0.0, 255.0].into_iter().take(if transparent {2} else {1}) {
            budget.next()?;
            let input = tract_ndarray::Array4::from_shape_fn(
                (1, 224, 224, 3), |(_, y, x, channel)| {
                    let pixel = resized[(x as u32, y as u32)];
                    let alpha = pixel[3] as f32 / 255.0;
                    (pixel[channel] as f32 * alpha + background * (1.0 - alpha)) / 255.0
                },
            );
            let scores = self.sexual.run(&[1, 224, 224, 3], input.as_slice().ok_or_else(MediaModels::unreadable)?)?;
            if scores.len() != 5 || scores.iter().any(|score| !score.is_finite() || !(0.0..=1.0).contains(score)) {
                return Err(MediaModels::unreadable());
            }
            if scores[1] + scores[3] >= 0.60 || scores[4] >= 0.85 {
                return Ok(true);
            }
            budget.next()?;
            let input = tract_ndarray::Array4::from_shape_fn(
                (1, 3, 224, 224), |(_, channel, y, x)| {
                    let pixel = resized[(x as u32, y as u32)];
                    let alpha = pixel[3] as f32 / 255.0;
                    pixel[channel] as f32 * alpha + background * (1.0 - alpha)
                },
            );
            let scores = self.gore.run(
                &[1, 3, 224, 224], input.as_slice().ok_or_else(MediaModels::unreadable)?,
            )?;
            if scores.len() != 3 || scores.iter().any(|score| !score.is_finite() || !(0.0..=1.0).contains(score))
                || (scores.iter().sum::<f32>() - 1.0).abs() > 0.01 {
                return Err(MediaModels::unreadable());
            }
            if scores[0] >= 0.65 {return Ok(true);}
        }
        budget.next()?;
        Ok(false)
    }

    fn check_sticker(
        &self, bytes: &[u8], image: &Image, budget: &mut ScanBudget,
        progress: &mut dyn FnMut(Arc<Video>, Duration),
    ) -> Result<bool, String> {
        match image::guess_format(bytes).map_err(|_| MediaModels::unreadable())? {
            image::ImageFormat::Gif => return self.check_video(Arc::from(bytes), budget, progress),
            image::ImageFormat::Png => {
                if image::codecs::png::PngDecoder::new(Cursor::new(bytes))
                    .map_err(|_| MediaModels::unreadable())?.is_apng().map_err(|_| MediaModels::unreadable())? {
                    return Err("This animated sticker's format cannot be fully checked. Choose a still sticker or a GIF.".into());
                }
            }
            image::ImageFormat::WebP => {
                if image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
                    .map_err(|_| MediaModels::unreadable())?.has_animation() {
                    return Err("This animated sticker's format cannot be fully checked. Choose a still sticker or a GIF.".into());
                }
            }
            image::ImageFormat::Jpeg => {},
            _ => return Err("This sticker's format cannot be checked. Choose another sticker.".into()),
        }
        self.check_image(image, budget)
    }

    fn check_video(&self, bytes: Arc<[u8]>, budget: &mut ScanBudget, progress: &mut dyn FnMut(Arc<Video>, Duration)) -> Result<bool, String> {
        let media = Media::read(Cursor::new(bytes)).map_err(|_| MediaModels::unreadable())?;
        let (width, height) = media.video.dimensions().ok_or_else(MediaModels::unreadable)?;
        MediaModels::dimensions(width, height)?;
        let duration = media.video.duration();
        if duration.is_zero() {return Err(MediaModels::unreadable());}
        if duration > Duration::from_secs(120) {return Err(ScanBudget::too_long());}
        let video = Arc::new(media.video);
        progress(video.clone(), Duration::ZERO);
        let mut cursor = video.cursor();
        let mut position = Duration::ZERO;
        while position < duration {
            budget.next()?;
            cursor.seek(position);
            let frame = cursor.video().ok_or_else(MediaModels::unreadable)?;
            if frame.corrupted || frame.duration.is_zero() {return Err(MediaModels::unreadable());}
            let end = frame.timestamp.checked_add(frame.duration).ok_or_else(MediaModels::unreadable)?;
            if end <= position {return Err(MediaModels::unreadable());}
            if self.check_image(&frame.image, budget)? {return Ok(true);}
            position = end;
            progress(video.clone(), end);
        }
        budget.next()?;
        Ok(false)
    }

    fn dimensions(width: u32, height: u32) -> Result<(), String> {
        if width == 0 || height == 0 {return Err(MediaModels::unreadable());}
        if u64::from(width) * u64::from(height) > 20_000_000 {
            return Err("This media is too large to check. Choose a smaller image or video.".into());
        }
        Ok(())
    }
}

#[cfg(feature = "media-models")]
pub enum MediaModel {
    Native(Box<dyn Fn(&[usize], &[f32]) -> Result<Vec<f32>, String> + Send + Sync>),
    Cpu(Box<TypedRunnableModel<TypedModel>>),
}

#[cfg(feature = "media-models")]
impl MediaModel {
    pub fn run(&self, shape: &[usize], values: &[f32]) -> Result<Vec<f32>, String> {
        match self {
            MediaModel::Native(predict) => predict(shape, values),
            MediaModel::Cpu(model) => {
                let output = model.run(tvec!(Tensor::from_shape(shape, values)
                    .map_err(|_| MediaModels::unreadable())?.into()))
                    .map_err(|_| MediaModels::unreadable())?;
                Ok(output.first().ok_or_else(MediaModels::unreadable)?
                    .to_array_view::<f32>().map_err(|_| MediaModels::unreadable())?.iter().copied().collect())
            }
        }
    }
}

#[cfg(feature = "media-models")]
pub enum ScanMedia {
    Photo(Arc<[u8]>),
    Sticker {
        bytes: Arc<[u8]>,
        image: Image,
    },
    Gif(Arc<[u8]>),
    Video {
        poster: Arc<[u8]>,
        bytes: Option<Arc<[u8]>>,
    },
}

#[cfg(feature = "media-models")]
impl ScanMedia {
    pub fn video(&self) -> Result<Video, String> {
        let bytes = match self {
            ScanMedia::Gif(bytes) | ScanMedia::Video {bytes: Some(bytes), ..} => bytes.clone(),
            ScanMedia::Sticker {bytes, ..} => bytes.clone(),
            _ => return Err(MediaModels::unreadable()),
        };
        Media::read(Cursor::new(bytes)).map(|media| media.video).map_err(|_| MediaModels::unreadable())
    }

    pub fn animated(&self) -> bool {
        match self {
            ScanMedia::Gif(_) | ScanMedia::Video {bytes: Some(_), ..} => true,
            ScanMedia::Sticker {bytes, ..} => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
            _ => false,
        }
    }

    pub fn cache_id(&self) -> Id {
        match self {
            ScanMedia::Photo(bytes) => Id::hash(&("photo", bytes.as_ref())),
            ScanMedia::Sticker {bytes, ..} => Id::hash(&("sticker", bytes.as_ref())),
            ScanMedia::Gif(bytes) => Id::hash(&("gif", bytes.as_ref())),
            ScanMedia::Video {poster, bytes} => Id::hash(&("video", poster.as_ref(), bytes.as_deref())),
        }
    }

    pub fn cache_key(&self, namespace: &str) -> String {
        let revision = Id::hash(&(
            Models::fingerprints(),
            "rgb224-fit-gray127-triangle-alpha-black-white-media-decoder-sexual-0.60-suggestive-0.85-gore-0.65-v4",
        ));
        format!("{namespace}.{revision}.{}", self.cache_id())
    }

    pub fn check(self, model: &MediaModels, mut progress: impl FnMut(Arc<Video>, Duration)) -> Result<bool, String> {
        let mut budget = ScanBudget {started: Instant::now(), frames: 0, seen: HashSet::new()};
        let flagged = match self {
            ScanMedia::Photo(bytes) => {
                budget.bytes(bytes.len())?;
                model.check_image(&Image::read(bytes.as_ref()).map_err(|_| MediaModels::unreadable())?, &mut budget)?
            }
            ScanMedia::Sticker {bytes, image} => {
                budget.bytes(bytes.len())?;
                model.check_sticker(&bytes, &image, &mut budget, &mut progress)?
            }
            ScanMedia::Video {poster, bytes} => {
                if model.check_image(&Image::read(poster.as_ref()).map_err(|_| MediaModels::unreadable())?, &mut budget)? {
                    return Ok(true);
                }
                if let Some(bytes) = bytes {
                    budget.bytes(bytes.len())?;
                    model.check_video(bytes, &mut budget, &mut progress)?
                } else {false}
            }
            ScanMedia::Gif(bytes) => {
                budget.bytes(bytes.len())?;
                if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
                    || bytes.get(4..8) == Some(b"ftyp") {
                    model.check_video(bytes, &mut budget, &mut progress)?
                } else {
                    return Err("This GIF's format cannot be checked. Choose another GIF.".into());
                }
            }
        };
        if flagged {return Ok(true);}
        budget.next()?;
        Ok(false)
    }
}

#[cfg(feature = "media-models")]
struct ScanBudget {
    started: Instant,
    frames: usize,
    seen: HashSet<Id>,
}

#[cfg(feature = "media-models")]
impl ScanBudget {
    fn next(&self) -> Result<(), String> {
        if self.started.elapsed() > Duration::from_secs(60) {Err(ScanBudget::too_long())} else {Ok(())}
    }

    fn frame(&mut self) -> Result<(), String> {
        self.frames += 1;
        if self.frames > 1_800 {return Err(ScanBudget::too_long());}
        self.next()
    }

    fn bytes(&self, bytes: usize) -> Result<(), String> {
        if bytes > 64 * 1024 * 1024 {
            return Err("These attachments are too large to check. Send smaller files or fewer attachments.".into());
        }
        self.next()
    }

    fn too_long() -> String {
        "This media takes too long to check. Use a shorter clip or remove it before sending.".into()
    }
}

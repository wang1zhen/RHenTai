//! Shared cache for covers and thumbnails.
use crate::backend::{Backend, ImageSource};
use crate::failure::{Failure, Outcome};
use crate::i18n::tr;
use crate::picture::Picture;
use gpui_kit::assets::IconName;
use gpui_kit::component::{button::*, spinner::Spinner, *};
use gpui_kit::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const BUDGET: usize = 192 * 1024 * 1024;
/// Largest cover drawn, at twice the density. Full pages used as covers would fill the budget.
const COVER: (u32, u32) = (640, 900);

enum Slot {
    #[allow(dead_code)]
    Loading(Task<()>),
    Ready(Arc<Picture>),
    Failed,
}

pub struct Images {
    backend: Arc<Backend>,
    slots: HashMap<ImageSource, (Slot, Instant)>,
    /// When an image was last drawn.
    drawn: Instant,
}

/// Fetches and decodes away from the interface thread.
async fn load(
    backend: Arc<Backend>,
    source: ImageSource,
    bounds: Option<(u32, u32)>,
) -> Outcome<Picture> {
    backend
        .read(move |backend| async move {
            let bytes = backend.image(source).await?;
            tokio::task::spawn_blocking(move || Picture::from_bytes(&bytes, bounds))
                .await
                .map_err(|_| Failure::new(tr("图片解码失败。")))?
        })
        .await
}

pub fn release(picture: &Picture, cx: &mut App) {
    for (_, strip) in &picture.strips {
        cx.drop_image(strip.clone(), None);
    }
}

impl Images {
    pub fn new(backend: Arc<Backend>) -> Self {
        Self {
            backend,
            slots: HashMap::new(),
            drawn: Instant::now(),
        }
    }

    fn get(
        &mut self,
        source: &ImageSource,
        bounds: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) -> Result<Arc<Picture>, bool> {
        self.drawn = Instant::now();
        if let Some((slot, used)) = self.slots.get_mut(source) {
            *used = self.drawn;
            return match slot {
                Slot::Ready(picture) => Ok(picture.clone()),
                Slot::Loading(_) => Err(false),
                Slot::Failed => Err(true),
            };
        }
        let loading = load(self.backend.clone(), source.clone(), bounds);
        let key = source.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = loading.await;
            let _ = this.update(cx, |this, cx| {
                let slot = match result {
                    Ok(picture) => Slot::Ready(Arc::new(picture)),
                    Err(_) => Slot::Failed,
                };
                this.slots.insert(key, (slot, this.drawn));
                this.trim(cx);
                cx.notify();
            });
        });
        self.slots
            .insert(source.clone(), (Slot::Loading(task), self.drawn));
        Err(false)
    }

    pub fn retry(&mut self, source: &ImageSource, cx: &mut Context<Self>) {
        self.slots.remove(source);
        cx.notify();
    }

    fn trim(&mut self, cx: &mut Context<Self>) {
        let mut ready: Vec<_> = self
            .slots
            .iter()
            .filter_map(|(source, (slot, used))| match slot {
                Slot::Ready(picture) => Some((*used, source.clone(), picture.bytes)),
                _ => None,
            })
            .collect();
        let mut total: usize = ready.iter().map(|entry| entry.2).sum();
        ready.sort_unstable_by_key(|entry| entry.0);
        for (used, source, bytes) in ready {
            // Dropping what is on screen would only make the next frame load it again.
            if total <= BUDGET || self.drawn - used < Duration::from_secs(1) {
                break;
            }
            total -= bytes;
            if let Some((Slot::Ready(picture), _)) = self.slots.remove(&source) {
                release(&picture, cx);
            }
        }
    }
}

/// A cover filling its box, with a retry button when loading failed.
pub fn cover(
    images: &Entity<Images>,
    source: ImageSource,
    alt: impl Into<SharedString>,
    width: Pixels,
    height: Pixels,
    cx: &mut App,
) -> AnyElement {
    let found = images.update(cx, |images, cx| images.get(&source, Some(COVER), cx));
    let frame = div()
        .w(width)
        .h(height)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded(px(6.))
        .bg(cx.theme().muted);
    match found {
        Ok(picture) => frame
            .child(
                img(picture.strips[0].1.clone())
                    .id("cover")
                    .role(Role::Image)
                    .aria_label(alt)
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element(),
        Err(false) => frame.child(Spinner::new()).into_any_element(),
        Err(true) => frame.child(retry(images, source)).into_any_element(),
    }
}

fn retry(images: &Entity<Images>, source: ImageSource) -> impl IntoElement + use<> {
    let images = images.clone();
    Button::new("retry-image")
        .ghost()
        .icon(IconName::RefreshCw)
        .accessibility_label(tr("重新加载图片"))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            images.update(cx, |images, cx| images.retry(&source, cx));
        })
}

/// One cell of a thumbnail sheet: the site packs several thumbnails into a single wide image.
pub fn sprite(
    images: &Entity<Images>,
    thumb: &rhentai_core::site::GalleryThumbnail,
    cx: &mut App,
) -> AnyElement {
    let source = ImageSource::Site(thumb.thumb_url.clone());
    let (Some(width), Some(height)) = (thumb.width, thumb.height) else {
        return cover(images, source, "", px(140.), px(200.), cx);
    };
    let found = images.update(cx, |images, cx| images.get(&source, None, cx));
    let (width, height) = (width.clamp(1, 400) as f32, height.clamp(1, 600) as f32);
    let frame = div()
        .relative()
        .w(px(width))
        .h(px(height))
        .overflow_hidden()
        .bg(cx.theme().muted);
    match found {
        Ok(picture) => frame
            .child(
                img(picture.strips[0].1.clone())
                    .absolute()
                    .top_0()
                    .left(px(thumb.offset_x.unwrap_or(0) as f32))
                    .w(px(picture.width as f32))
                    .h(px(picture.height as f32)),
            )
            .into_any_element(),
        Err(false) => frame.into_any_element(),
        Err(true) => frame.child(retry(images, source)).into_any_element(),
    }
}

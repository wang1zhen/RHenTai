//! Where the reader gets its pages, and how pages pair up into spreads.
use crate::backend::Backend;
use crate::failure::{Failure, Outcome};
use rhentai_core::site::{GalleryDetail, GalleryDetailRequest, GalleryPageRequest, SiteKind};
use std::collections::HashMap;
use std::sync::Arc;
use url::Url;

#[derive(Clone)]
struct Online {
    token: String,
    per_index: u32,
    links: Arc<tokio::sync::Mutex<Links>>,
}

#[derive(Default)]
struct Links {
    tokens: HashMap<u32, String>,
    /// Handed back to the site on retry so it picks a different image server.
    reload: HashMap<u32, String>,
}

#[derive(Clone)]
pub struct Book {
    pub site: SiteKind,
    pub gid: u64,
    pub title: String,
    pub total: u32,
    online: Option<Online>,
    local: String,
}

impl Book {
    pub fn local(book: &rhentai_core::library::LocalBook) -> Self {
        Self {
            site: book.metadata.site,
            gid: book.metadata.gid,
            title: book.metadata.title.clone(),
            total: book.metadata.page_count,
            online: None,
            local: book.id.clone(),
        }
    }

    pub fn online(site: SiteKind, detail: &GalleryDetail) -> Self {
        let on_index = detail.thumbnails.len() as u32;
        // Only the first index page reveals the size; a later one may be the short last page.
        let per_index = if detail.current_thumb_page == 0 && on_index > 0 {
            on_index
        } else {
            detail
                .thumbnails
                .first()
                .filter(|_| detail.current_thumb_page > 0)
                .map_or(20, |thumb| {
                    ((thumb.page_number - 1) / detail.current_thumb_page).max(1)
                })
        };
        let tokens = detail
            .thumbnails
            .iter()
            .map(|thumb| (thumb.page_number, thumb.page_token.clone()))
            .collect();
        Self {
            site,
            gid: detail.gid,
            title: detail.title.clone(),
            total: detail.page_count.max(1),
            online: Some(Online {
                token: detail.token.clone(),
                per_index,
                links: Arc::new(tokio::sync::Mutex::new(Links {
                    tokens,
                    ..Default::default()
                })),
            }),
            local: String::new(),
        }
    }

    pub fn is_local(&self) -> bool {
        self.online.is_none()
    }

    pub async fn fetch(self: Arc<Self>, backend: Arc<Backend>, page: u32) -> Outcome<Vec<u8>> {
        let Some(online) = &self.online else {
            let id = self.local.clone();
            return backend
                .library(move |service| Ok(service.store().local_page(&id, page)?.0))
                .await;
        };
        let client = backend.client();
        let image_url = {
            // Held across the lookup so neighbouring pages do not fetch the same index twice.
            let mut links = online.links.lock().await;
            if !links.tokens.contains_key(&page) {
                let index = client
                    .fetch_gallery_detail(GalleryDetailRequest {
                        gid: self.gid,
                        token: online.token.clone(),
                        site: self.site,
                        thumb_page: Some((page - 1) / online.per_index),
                    })
                    .await?;
                for thumb in index.thumbnails {
                    links.tokens.insert(thumb.page_number, thumb.page_token);
                }
            }
            let page_token = links
                .tokens
                .get(&page)
                .cloned()
                .ok_or_else(|| Failure::new("没有找到这一页的链接，请重新打开画廊。"))?;
            let reload_key = links.reload.remove(&page);
            let found = client
                .fetch_image_page(GalleryPageRequest {
                    gid: self.gid,
                    page_token,
                    page,
                    site: self.site,
                    reload_key,
                })
                .await?;
            for link in [&found.next_page_url, &found.prev_page_url] {
                if let Some((page, token)) = link
                    .as_deref()
                    .and_then(|link| page_link(link, self.gid, self.site))
                {
                    links.tokens.insert(page, token);
                }
            }
            if let Some(key) = found.reload_key {
                links.reload.insert(page, key);
            }
            found.image_url
        };
        let bytes = client.fetch_asset_bytes(&image_url).await?;
        online.links.lock().await.reload.remove(&page);
        Ok(bytes)
    }
}

fn page_link(link: &str, gid: u64, site: SiteKind) -> Option<(u32, String)> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "https" || url.host_str() != Some(site.host()) || url.port().is_some() {
        return None;
    }
    let mut parts = url.path().strip_prefix("/s/")?.split('/');
    let (token, target) = (parts.next()?, parts.next()?);
    let (linked, page) = target.split_once('-')?;
    let valid = parts.next().is_none()
        && token.len() == 10
        && token.bytes().all(|b| b.is_ascii_hexdigit())
        && linked.parse() == Ok(gid);
    let page = page
        .parse()
        .ok()
        .filter(|page| (1..=100_000).contains(page));
    valid.then_some((page?, token.to_owned()))
}

/// The one or two pages shown together with `page`, in reading order.
pub fn spread(page: u32, total: u32, double: bool, cover_alone: bool) -> (u32, Option<u32>) {
    let page = page.clamp(1, total.max(1));
    if !double || (cover_alone && page == 1) {
        return (page, None);
    }
    let shift = u32::from(cover_alone);
    let first = page - (page - 1 - shift) % 2;
    (first, (first < total).then_some(first + 1))
}

/// First page of the neighbouring spread, or `None` at either end of the book.
pub fn turn(page: u32, forward: bool, total: u32, double: bool, cover_alone: bool) -> Option<u32> {
    let (first, second) = spread(page, total, double, cover_alone);
    let target = if forward {
        second.unwrap_or(first) + 1
    } else {
        first - 1
    };
    (1..=total)
        .contains(&target)
        .then(|| spread(target, total, double, cover_alone).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreads_pair_pages_like_a_printed_book() {
        assert_eq!(spread(3, 5, false, true), (3, None));
        assert_eq!(spread(1, 5, true, true), (1, None));
        assert_eq!(spread(3, 5, true, true), (2, Some(3)));
        assert_eq!(spread(4, 4, true, true), (4, None));
        assert_eq!(spread(2, 5, true, false), (1, Some(2)));
        assert_eq!(spread(5, 5, true, false), (5, None));
        assert_eq!(spread(99, 5, false, false), (5, None));
    }

    #[test]
    fn turning_visits_every_page_once_and_stops_at_both_ends() {
        for total in 1..8 {
            for (double, cover) in [(false, true), (true, true), (true, false)] {
                let mut seen = Vec::new();
                let mut page = Some(1);
                let mut last = 1;
                while let Some(current) = page {
                    last = current;
                    let (first, second) = spread(current, total, double, cover);
                    seen.push(first);
                    seen.extend(second);
                    page = turn(current, true, total, double, cover);
                }
                assert_eq!(seen, (1..=total).collect::<Vec<_>>());
                while let Some(previous) = turn(last, false, total, double, cover) {
                    last = previous;
                }
                assert_eq!(last, 1);
            }
        }
    }

    #[test]
    fn neighbour_links_must_belong_to_this_gallery_and_site() {
        let ok = "https://e-hentai.org/s/0123456789/42-7";
        assert_eq!(
            page_link(ok, 42, SiteKind::Eh),
            Some((7, "0123456789".into()))
        );
        assert!(page_link(ok, 43, SiteKind::Eh).is_none());
        assert!(page_link(ok, 42, SiteKind::Ex).is_none());
        for bad in [
            "http://e-hentai.org/s/0123456789/42-7",
            "https://e-hentai.org/s/0123456789/42-0",
            "https://e-hentai.org/s/012345678z/42-7",
            "https://e-hentai.org/s/0123456789/42-7/x",
        ] {
            assert!(page_link(bad, 42, SiteKind::Eh).is_none(), "{bad}");
        }
    }
}

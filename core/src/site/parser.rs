use crate::site::error::{classify_upstream_html, SiteError};
use crate::site::policy::SiteKind;
use crate::ErrorCode;
use scraper::{ElementRef, Html, Node, Selector};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GalleryListItem {
    pub gid: u64,
    pub token: String,
    pub title: String,
    pub category: String,
    pub thumb_url: String,
    pub page_count: Option<u32>,
    pub rating: f64,
    pub posted_at: String,
    pub uploader: Option<String>,
    pub favorite_slot: Option<u8>,
    pub favorite_name: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GalleryListPage {
    pub items: Vec<GalleryListItem>,
    pub next_cursor: Option<String>,
    pub prev_cursor: Option<String>,
    pub total_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GalleryThumbnail {
    pub page_number: u32,
    pub page_token: String,
    pub page_url: String,
    pub thumb_url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub offset_x: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GalleryComment {
    pub id: u64,
    pub is_uploader: bool,
    pub author: String,
    pub posted_at: String,
    pub edited_at: Option<String>,
    pub score: Option<String>,
    pub plain_text: String,
}

/// Another upload of the same gallery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GalleryVersion {
    pub gid: u64,
    pub token: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GalleryDetail {
    pub gid: u64,
    pub token: String,
    pub title: String,
    pub title_jpn: Option<String>,
    pub category: String,
    pub cover_url: String,
    pub uploader: Option<String>,
    pub posted_at: String,
    pub language: Option<String>,
    pub file_size: Option<String>,
    pub page_count: u32,
    pub rating_avg: f64,
    pub rating_count: u32,
    pub rating_user: Option<f64>,
    pub favorite_count: u32,
    pub favorite_slot: Option<u8>,
    pub favorite_name: Option<String>,
    pub tags: BTreeMap<String, Vec<String>>,
    /// Later uploads that replace this one, oldest first.
    pub newer_versions: Vec<GalleryVersion>,
    pub thumbnails: Vec<GalleryThumbnail>,
    pub current_thumb_page: u32,
    pub total_thumb_pages: u32,
    pub comments: Vec<GalleryComment>,
}

/// Internal parsed result for gallery detail that holds the inline `apiuid`/`apikey`
/// strictly inside Rust memory and never serializes them to the renderer.
#[derive(Debug, Clone)]
pub struct ParsedGalleryDetailWithContext {
    pub detail: GalleryDetail,
    pub apiuid: Option<u64>,
    pub apikey: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GalleryImagePage {
    pub gid: u64,
    pub page_number: u32,
    pub total_pages: u32,
    pub image_url: String,
    pub width: u32,
    pub height: u32,
    pub reload_key: Option<String>,
    pub sha1_prefix: Option<String>,
    pub next_page_url: Option<String>,
    pub prev_page_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteCategoryInfo {
    pub favcat: u8,
    pub name: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FavoritesPage {
    pub categories: Vec<FavoriteCategoryInfo>,
    pub page: GalleryListPage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RatingSubmitResult {
    pub rating_avg: f64,
    pub rating_usr: f64,
    pub rating_cnt: u32,
}

fn sel(pattern: &str) -> Selector {
    Selector::parse(pattern).expect("valid static CSS selector")
}

/// Parses a gallery list / search / bookshelf HTML page.
/// Rejects unknown HTML structures instead of returning a silent empty list.
pub fn parse_gallery_list_html(
    html: &str,
    status: u16,
    content_type: Option<&str>,
) -> Result<GalleryListPage, SiteError> {
    classify_upstream_html(status, content_type, html)?;
    let doc = Html::parse_document(html);

    let searchtext_sel = sel(".searchtext, p.ip");
    let total_text = doc
        .select(&searchtext_sel)
        .next()
        .map(|el| normalize_inline_ws(&el.text().collect::<String>()));

    // Check explicit empty search result marker
    let no_hits_sel = sel("p.ip, .ido");
    let has_no_hits_marker = doc.select(&no_hits_sel).any(|el| {
        let t = el.text().collect::<String>();
        t.contains("No hits found")
            || t.contains("No unfiltered results")
            || t.contains("There are no galleries in this favorite")
    });

    let table_sel = sel("table.itg.gltc, table.itg.glte, table.itg.gltm, div.itg.gld");
    let Some(container) = doc.select(&table_sel).next() else {
        if has_no_hits_marker {
            return Ok(GalleryListPage {
                items: Vec::new(),
                next_cursor: None,
                prev_cursor: None,
                total_text: total_text.or_else(|| Some("No hits found".to_string())),
            });
        }
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Unknown gallery list HTML structure: missing .itg gallery table and no valid empty-result marker",
        ));
    };

    let (next_cursor, prev_cursor) = parse_cursor_links(&doc);
    let container_classes: Vec<&str> = container.value().classes().collect();

    let mut items = Vec::new();
    if container_classes.contains(&"gld") {
        let div_sel = sel("div.gl1t");
        let fallback_div_sel = sel("div");
        let item_nodes: Vec<ElementRef> = {
            let explicit: Vec<ElementRef> = container.select(&div_sel).collect();
            if !explicit.is_empty() {
                explicit
            } else {
                container
                    .children()
                    .filter_map(ElementRef::wrap)
                    .filter(|el| el.select(&sel("a")).next().is_some())
                    .collect()
            }
        };
        let _ = fallback_div_sel;
        for node in item_nodes {
            if let Some(item) = parse_gallery_row_or_tile(node)? {
                items.push(item);
            }
        }
    } else {
        let tr_sel = sel("tr");
        let mut data_row_candidates = 0usize;
        for tr in container.select(&tr_sel) {
            if tr.select(&sel("th")).next().is_some() {
                continue;
            }
            let td_count = tr.select(&sel("td")).count();
            if td_count <= 1 {
                continue;
            }
            data_row_candidates += 1;
            if let Some(item) = parse_gallery_row_or_tile(tr)? {
                items.push(item);
            }
        }
        if data_row_candidates > 0 && items.is_empty() {
            return Err(SiteError::new(
                ErrorCode::ParseError,
                "Gallery list table contained rows but none matched valid gallery link structure",
            ));
        }
    }

    if items.is_empty() && !has_no_hits_marker {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Gallery list container had zero items without an explicit empty-result marker",
        ));
    }

    Ok(GalleryListPage {
        items,
        next_cursor,
        prev_cursor,
        total_text,
    })
}

fn parse_gallery_row_or_tile(el: ElementRef<'_>) -> Result<Option<GalleryListItem>, SiteError> {
    let a_sel = sel("a[href]");
    let mut gid_token: Option<(u64, String)> = None;
    for a in el.select(&a_sel) {
        if let Some(href) = a.value().attr("href") {
            if let Some(parsed) = parse_gallery_url_gid_token(href) {
                gid_token = Some(parsed);
                break;
            }
        }
    }

    let Some((gid, token)) = gid_token else {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Gallery row is missing a valid /g/{gid}/{token}/ link",
        ));
    };

    let glink_sel = sel(".glink");
    let title = el
        .select(&glink_sel)
        .next()
        .map(|n| normalize_inline_ws(&n.text().collect::<String>()))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SiteError::new(
                ErrorCode::ParseError,
                format!("Gallery row {} is missing .glink title", gid),
            )
        })?;

    let cat_sel = sel(".cn, .cs, .gl1m > div");
    let category = el
        .select(&cat_sel)
        .next()
        .map(|n| normalize_inline_ws(&n.text().collect::<String>()))
        .unwrap_or_else(|| "Misc".to_string());

    let img_sel = sel("img");
    let thumb_url = el
        .select(&img_sel)
        .next()
        .and_then(|img| {
            img.value()
                .attr("data-src")
                .or_else(|| img.value().attr("src"))
        })
        .unwrap_or("")
        .trim()
        .to_string();

    let ir_sel = sel(".ir");
    let rating = el
        .select(&ir_sel)
        .next()
        .and_then(|ir| ir.value().attr("style"))
        .and_then(parse_star_style_rating)
        .unwrap_or(0.0);

    let posted_sel = sel("div[id^=\"posted_\"]");
    let mut posted_at = String::new();
    let mut favorite_slot = None;
    let mut favorite_name = None;
    if let Some(posted_el) = el.select(&posted_sel).next() {
        posted_at = normalize_inline_ws(&posted_el.text().collect::<String>());
        if let Some(title_attr) = posted_el.value().attr("title") {
            if !title_attr.trim().is_empty() {
                favorite_name = Some(title_attr.trim().to_string());
            }
        }
        if let Some(style_attr) = posted_el.value().attr("style") {
            favorite_slot = parse_favorite_slot_from_border_color(style_attr);
        }
    }

    let mut page_count = None;
    let div_sel = sel("div");
    for d in el.select(&div_sel) {
        let txt = normalize_inline_ws(&d.text().collect::<String>());
        if let Some(num_str) = txt
            .strip_suffix(" pages")
            .or_else(|| txt.strip_suffix(" page"))
        {
            if let Ok(n) = num_str.trim().parse::<u32>() {
                page_count = Some(n);
                break;
            }
        }
    }

    let uploader_sel = sel("a[href*=\"/uploader/\"]");
    let uploader = el
        .select(&uploader_sel)
        .next()
        .map(|u| normalize_inline_ws(&u.text().collect::<String>()))
        .filter(|s| !s.is_empty());

    let tag_sel = sel(".gt, .gtl, div[title*=\":\"]");
    let mut tags = Vec::new();
    for t in el.select(&tag_sel) {
        if let Some(title_attr) = t.value().attr("title") {
            let trimmed = title_attr.trim();
            if !trimmed.is_empty() && !tags.contains(&trimmed.to_string()) {
                tags.push(trimmed.to_string());
            }
        }
    }

    Ok(Some(GalleryListItem {
        gid,
        token,
        title,
        category,
        thumb_url,
        page_count,
        rating,
        posted_at,
        uploader,
        favorite_slot,
        favorite_name,
        tags,
    }))
}

fn parse_cursor_links(doc: &Html) -> (Option<String>, Option<String>) {
    let unext_sel = sel("#unext, #dnext");
    let uprev_sel = sel("#uprev, #dprev");

    let next_cursor = doc
        .select(&unext_sel)
        .find_map(|el| el.value().attr("href"))
        .and_then(|href| {
            extract_query_param(href, "next").or_else(|| extract_query_param(href, "page"))
        });

    let prev_cursor = doc
        .select(&uprev_sel)
        .find_map(|el| el.value().attr("href"))
        .and_then(|href| {
            extract_query_param(href, "prev").or_else(|| extract_query_param(href, "page"))
        });

    if next_cursor.is_none() && prev_cursor.is_none() {
        return parse_numbered_pages(doc);
    }
    (next_cursor, prev_cursor)
}

/// Rankings are numbered from 0 (`p=`) and mark the current page in a `.ptt` table.
fn parse_numbered_pages(doc: &Html) -> (Option<String>, Option<String>) {
    let current = doc
        .select(&sel("table.ptt td.ptds"))
        .next()
        .and_then(|cell| cell.text().collect::<String>().trim().parse::<u32>().ok());
    let Some(current) = current.filter(|page| *page > 0) else {
        return (None, None);
    };
    let more = doc
        .select(&sel("table.ptt a[href]"))
        .filter_map(|link| link.text().collect::<String>().trim().parse::<u32>().ok())
        .any(|page| page > current);
    (
        more.then(|| current.to_string()),
        (current > 1).then(|| (current - 2).to_string()),
    )
}

/// Parses a gallery detail HTML page, extracting metadata, tags, thumbnail page info,
/// comments (plain text), rating details, and inline script `apiuid`/`apikey`.
pub fn parse_gallery_detail_html(
    html: &str,
    status: u16,
    content_type: Option<&str>,
    fallback_gid: u64,
    fallback_token: &str,
    site: SiteKind,
) -> Result<ParsedGalleryDetailWithContext, SiteError> {
    classify_upstream_html(status, content_type, html)?;
    let doc = Html::parse_document(html);

    let gn_sel = sel("#gn");
    let title = doc
        .select(&gn_sel)
        .next()
        .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SiteError::new(
                ErrorCode::ParseError,
                "Unknown gallery detail HTML structure: missing #gn title element",
            )
        })?;

    let gj_sel = sel("#gj");
    let title_jpn = doc
        .select(&gj_sel)
        .next()
        .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
        .filter(|s| !s.is_empty());

    let (script_gid, script_token, apiuid, apikey) = extract_detail_script_vars(html);
    let gid = script_gid.unwrap_or(fallback_gid);
    let token = script_token.unwrap_or_else(|| fallback_token.to_string());

    let cat_sel = sel("#gdc .cs, #gdc div");
    let category = doc
        .select(&cat_sel)
        .next()
        .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Misc".to_string());

    let cover_sel = sel("#gd1 div, #gd1 img");
    let cover_url = doc
        .select(&cover_sel)
        .find_map(|el| {
            el.value()
                .attr("src")
                .map(|s| s.to_string())
                .or_else(|| el.value().attr("style").and_then(extract_css_url))
        })
        .unwrap_or_default();

    let uploader_sel = sel("#gdn a, #gdn");
    let uploader = doc
        .select(&uploader_sel)
        .next()
        .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
        .filter(|s| !s.is_empty() && s != "(Disowned)");

    // Parse #gdd metadata rows by label (.gdt1 / .gdt2)
    let gdd_row_sel = sel("#gdd tr");
    let gdt1_sel = sel(".gdt1");
    let gdt2_sel = sel(".gdt2");
    let mut posted_at = String::new();
    let mut language = None;
    let mut file_size = None;
    let mut page_count: Option<u32> = None;
    let mut favorite_count: u32 = 0;

    for tr in doc.select(&gdd_row_sel) {
        let Some(label_el) = tr.select(&gdt1_sel).next() else {
            continue;
        };
        let Some(val_el) = tr.select(&gdt2_sel).next() else {
            continue;
        };
        let label = normalize_inline_ws(&label_el.text().collect::<String>()).to_ascii_lowercase();
        let val = normalize_inline_ws(&val_el.text().collect::<String>());
        if label.starts_with("posted") {
            posted_at = val;
        } else if label.starts_with("language") {
            let clean_lang = val.replace("TR", "").trim().to_string();
            if !clean_lang.is_empty() {
                language = Some(clean_lang);
            }
        } else if label.starts_with("file size") {
            file_size = Some(val);
        } else if label.starts_with("length") {
            if let Some(num_str) = val.split_whitespace().next() {
                if let Ok(n) = num_str.replace(',', "").parse::<u32>() {
                    page_count = Some(n);
                }
            }
        } else if label.starts_with("favorited") {
            favorite_count = parse_favorite_count_text(&val);
        }
    }

    let page_count = page_count.ok_or_else(|| {
        SiteError::new(
            ErrorCode::ParseError,
            "Gallery detail HTML is missing valid Length / page count in #gdd",
        )
    })?;

    // Rating average (#rating_label), rating count (#rating_count), and explicit personal rating (#rating_image)
    let rating_label_sel = sel("#rating_label");
    let rating_avg = doc
        .select(&rating_label_sel)
        .next()
        .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
        .and_then(|txt| parse_average_rating_label(&txt))
        .unwrap_or(0.0);

    let rating_count_sel = sel("#rating_count");
    let rating_count = doc
        .select(&rating_count_sel)
        .next()
        .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
        .and_then(|txt| txt.replace(',', "").parse::<u32>().ok())
        .unwrap_or(0);

    let rating_image_sel = sel("#rating_image");
    let rating_user = doc
        .select(&rating_image_sel)
        .next()
        .and_then(|el| parse_user_rating_from_rating_image(el));

    // Favorite status on detail page
    let fav_icon_sel = sel("#fav .i");
    let favorite_slot = doc
        .select(&fav_icon_sel)
        .next()
        .and_then(|el| el.value().attr("style"))
        .and_then(parse_favorite_slot_from_sprite_offset);

    let fav_link_sel = sel("#favoritelink");
    let favorite_name = if favorite_slot.is_some() {
        doc.select(&fav_link_sel)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .filter(|s| !s.is_empty() && !s.contains("Add to Favorites"))
    } else {
        None
    };

    let tags = parse_detail_tags(&doc);
    let newer_versions = doc
        .select(&sel("#gnd a[href]"))
        .filter_map(|link| {
            let (gid, token) = parse_gallery_url_gid_token(link.value().attr("href")?)?;
            Some(GalleryVersion {
                gid,
                token,
                title: normalize_inline_ws(&link.text().collect::<String>()),
            })
        })
        .collect();
    let thumbnails = parse_detail_thumbnails(&doc, site)?;
    let (current_thumb_page, total_thumb_pages) = parse_detail_thumb_pagination(&doc);
    let comments = parse_comments_from_doc(&doc)?;

    Ok(ParsedGalleryDetailWithContext {
        detail: GalleryDetail {
            gid,
            token,
            title,
            title_jpn,
            category,
            cover_url,
            uploader,
            posted_at,
            language,
            file_size,
            page_count,
            rating_avg,
            rating_count,
            rating_user,
            favorite_count,
            favorite_slot,
            favorite_name,
            tags,
            newer_versions,
            thumbnails,
            current_thumb_page,
            total_thumb_pages,
            comments,
        },
        apiuid,
        apikey,
    })
}

/// Parses comments from a gallery detail HTML document (`#cdiv > .c1`).
/// Converts comment markup into safe plain text without passing raw HTML to the renderer.
pub fn parse_gallery_comments_html(
    html: &str,
    status: u16,
    content_type: Option<&str>,
) -> Result<Vec<GalleryComment>, SiteError> {
    classify_upstream_html(status, content_type, html)?;
    let doc = Html::parse_document(html);

    // Ensure the page is actually a gallery detail document (has #cdiv or #gn)
    let marker_sel = sel("#cdiv, #gn");
    if doc.select(&marker_sel).next().is_none() {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Unknown HTML structure when parsing gallery comments: missing #cdiv and #gn",
        ));
    }

    parse_comments_from_doc(&doc)
}

/// Snapshot of a single comment owned by the current authenticated user on a gallery detail page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCommentSnapshotEntry {
    pub id: u64,
    pub normalized_text: String,
}

/// Baseline snapshot of the current authenticated user's comments on a gallery detail page,
/// captured before dispatching a comment `POST` so post-write validation can prove an actual
/// state transition (new comment ID or appended text on an existing comment ID) under the same
/// trusted identity (`showuser={member_id}` or `.c4` `[Edit]` action).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCommentSnapshot {
    pub entries: Vec<UserCommentSnapshotEntry>,
}

/// Extracts a baseline `UserCommentSnapshot` of comments owned by the current user from a gallery
/// detail HTML document.
///
/// Identity rules:
/// - If `expected_member_id` is `Some(mid)` (non-empty), a non-uploader comment (`id != 0`) is owned
///   by the current user if its `.c3 a[href]` has `showuser={mid}` OR its `.c4 a` has an `[Edit]`
///   action (`edit_comment`).
/// - If `expected_member_id` is `None` or empty, a non-uploader comment is owned by the current user
///   ONLY if its `.c4 a` has an explicit `[Edit]` action (`edit_comment`). It NEVER falls back to
///   matching author display names or arbitrary comments.
pub fn extract_user_comment_snapshot_html(
    html: &str,
    status: u16,
    content_type: Option<&str>,
    fallback_gid: u64,
    fallback_token: &str,
    site: SiteKind,
    expected_member_id: Option<&str>,
) -> Result<UserCommentSnapshot, SiteError> {
    classify_upstream_html(status, content_type, html)?;
    let _ = parse_gallery_detail_html(
        html,
        status,
        content_type,
        fallback_gid,
        fallback_token,
        site,
    )?;
    let doc = Html::parse_document(html);
    extract_user_comment_snapshot_from_doc(&doc, expected_member_id)
}

fn extract_user_comment_snapshot_from_doc(
    doc: &Html,
    expected_member_id: Option<&str>,
) -> Result<UserCommentSnapshot, SiteError> {
    let c1_sel = sel("#cdiv > .c1, #cdiv div.c1");
    let c6_sel = sel(".c6");
    let c3_a_sel = sel(".c2 .c3 a[href], .c3 a[href]");
    let c4_a_sel = sel(".c2 .c4 a, .c4 a");

    let clean_mid = expected_member_id.map(str::trim).filter(|s| !s.is_empty());
    let mut entries = Vec::new();

    for c1 in doc.select(&c1_sel) {
        let Some(c6) = c1.select(&c6_sel).next() else {
            return Err(SiteError::new(
                ErrorCode::ParseError,
                "Malformed comment block in #cdiv: .c1 is missing .c6 body element",
            ));
        };
        let id_attr = c6.value().attr("id").unwrap_or("");
        let Some(id_str) = id_attr.strip_prefix("comment_") else {
            return Err(SiteError::new(
                ErrorCode::ParseError,
                format!(
                    "Malformed comment .c6 id attribute '{}': expected 'comment_<id>'",
                    id_attr
                ),
            ));
        };
        let id = id_str.parse::<u64>().map_err(|_| {
            SiteError::new(
                ErrorCode::ParseError,
                format!("Invalid numeric comment id in '{}'", id_attr),
            )
        })?;
        if id == 0 {
            continue;
        }

        let has_edit_link = c1.select(&c4_a_sel).any(|a| {
            let txt = normalize_inline_ws(&a.text().collect::<String>());
            txt.eq_ignore_ascii_case("edit")
                || a.value()
                    .attr("onclick")
                    .is_some_and(|oc| oc.contains("edit_comment"))
        });

        let matches_member_id = clean_mid.is_some_and(|mid| {
            let needle = format!("showuser={}", mid);
            c1.select(&c3_a_sel).any(|a| {
                a.value()
                    .attr("href")
                    .is_some_and(|href| verify_showuser_param(href, &needle))
            })
        });

        if has_edit_link || matches_member_id {
            let normalized_text = normalize_comment_match_text(&extract_safe_plain_text(c6));
            entries.push(UserCommentSnapshotEntry {
                id,
                normalized_text,
            });
        }
    }

    Ok(UserCommentSnapshot { entries })
}

/// Inspects the response HTML of a `POST` comment submission against a pre-POST `baseline` snapshot
/// of the current user's comments.
///
/// Rules:
/// 1. Detects explicit comment errors (`p.br`, `#chd + p`) and returns a definite error.
/// 2. Verifies the response is a structurally valid gallery detail page.
/// 3. Extracts the post-write `UserCommentSnapshot` using only trusted owner markers
///    (`showuser={member_id}` or `.c4` `[Edit]` link; never author display name or unowned text).
/// 4. Requires positive delta evidence against `baseline`:
///    - Either a new comment (`id` not present in `baseline`) owned by the current user whose
///      normalized plain text equals `normalized_submitted`, OR
///    - An existing comment (`id` present in `baseline`) owned by the current user whose normalized
///      plain text strictly grew (`after.normalized_text != before.normalized_text`) by appending
///      `normalized_submitted` to `before.normalized_text`.
/// 5. If owner identity cannot be confirmed, or the user already had a comment with the same text/substring
///    that did not actually change, or the page is a stale snapshot, returns `WriteUncertain`
///    (`uncertain_outcome = true`).
#[allow(clippy::too_many_arguments)]
pub fn validate_comment_post_response_html(
    html: &str,
    status: u16,
    content_type: Option<&str>,
    fallback_gid: u64,
    fallback_token: &str,
    site: SiteKind,
    submitted_text: &str,
    expected_member_id: Option<&str>,
    baseline: &UserCommentSnapshot,
) -> Result<Vec<GalleryComment>, SiteError> {
    classify_upstream_html(status, content_type, html)
        .map_err(|e| SiteError::uncertain(e.code, e.message))?;
    let doc = Html::parse_document(html);

    let err_sel = sel("p.br, #chd + p, #cdiv p.br");
    for el in doc.select(&err_sel) {
        let msg = normalize_inline_ws(&el.text().collect::<String>());
        if !msg.is_empty() {
            return Err(classify_comment_error_message(&msg));
        }
    }

    // Parse as full detail page to verify structural integrity and extract updated comments.
    // Any parse failure after POST dispatch is an uncertain write outcome.
    let parsed = parse_gallery_detail_html(
        html,
        status,
        content_type,
        fallback_gid,
        fallback_token,
        site,
    )
    .map_err(|mut e| {
        e.uncertain_outcome = true;
        e
    })?;

    let normalized_submitted = normalize_comment_match_text(submitted_text);
    if normalized_submitted.is_empty() {
        return Err(SiteError::new(
            ErrorCode::CommentRejected,
            "Comment text must not be empty",
        ));
    }

    let after_snapshot =
        extract_user_comment_snapshot_from_doc(&doc, expected_member_id).map_err(|mut e| {
            e.uncertain_outcome = true;
            e
        })?;

    if !verify_user_comment_snapshot_delta(baseline, &after_snapshot, &normalized_submitted) {
        return Err(SiteError::uncertain(
            ErrorCode::WriteUncertain,
            "Comment submission response was a detail page without explicit error, but no new or appended comment by the current user could be verified against the pre-post snapshot",
        ));
    }

    Ok(parsed.detail.comments)
}

fn normalize_comment_match_text(s: &str) -> String {
    s.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn verify_user_comment_snapshot_delta(
    before: &UserCommentSnapshot,
    after: &UserCommentSnapshot,
    normalized_submitted: &str,
) -> bool {
    for post_entry in &after.entries {
        match before.entries.iter().find(|b| b.id == post_entry.id) {
            None => {
                // Brand-new comment ID owned by current user: normalized text must equal submitted text
                if post_entry.normalized_text == normalized_submitted {
                    return true;
                }
            }
            Some(prev_entry) => {
                // Existing comment ID owned by current user: must have strictly changed by appending submitted text
                if post_entry.normalized_text != prev_entry.normalized_text
                    && is_appended_comment_text(
                        &prev_entry.normalized_text,
                        &post_entry.normalized_text,
                        normalized_submitted,
                    )
                {
                    return true;
                }
            }
        }
    }
    false
}

fn is_appended_comment_text(before_text: &str, after_text: &str, submitted_text: &str) -> bool {
    let Some(rest) = after_text.strip_prefix(before_text) else {
        return false;
    };
    let trimmed_rest = rest.trim();
    !trimmed_rest.is_empty() && trimmed_rest == submitted_text
}

fn verify_showuser_param(href: &str, needle: &str) -> bool {
    if let Some(pos) = href.find(needle) {
        let after = &href[pos + needle.len()..];
        after.is_empty() || !after.chars().next().unwrap().is_ascii_digit()
    } else {
        false
    }
}

fn classify_comment_error_message(msg: &str) -> SiteError {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("too short") || lower.contains("more than 10") || lower.contains("empty") {
        SiteError::new(ErrorCode::CommentRejected, msg)
    } else if lower.contains("wait")
        || lower.contains("flood")
        || lower.contains("too fast")
        || lower.contains("slow down")
    {
        SiteError::new(ErrorCode::RateLimited, msg)
    } else if lower.contains("log in") || lower.contains("logged in") {
        SiteError::new(ErrorCode::AuthRequired, msg)
    } else {
        SiteError::new(ErrorCode::CommentRejected, msg)
    }
}

fn parse_comments_from_doc(doc: &Html) -> Result<Vec<GalleryComment>, SiteError> {
    let c1_sel = sel("#cdiv > .c1, #cdiv div.c1");
    let c6_sel = sel(".c6");
    let author_sel = sel(".c2 .c3 a");
    let c3_sel = sel(".c2 .c3, .c3");
    let score_sel = sel(".c2 .c5 span, .c5 span");
    let edit_sel = sel(".c8 > strong, .c8 strong");

    let mut comments = Vec::new();
    for c1 in doc.select(&c1_sel) {
        let Some(c6) = c1.select(&c6_sel).next() else {
            return Err(SiteError::new(
                ErrorCode::ParseError,
                "Malformed comment block in #cdiv: .c1 is missing .c6 body element",
            ));
        };

        let id_attr = c6.value().attr("id").unwrap_or("");
        let Some(id_str) = id_attr.strip_prefix("comment_") else {
            return Err(SiteError::new(
                ErrorCode::ParseError,
                format!(
                    "Malformed comment .c6 id attribute '{}': expected 'comment_<id>'",
                    id_attr
                ),
            ));
        };
        let id = id_str.parse::<u64>().map_err(|_| {
            SiteError::new(
                ErrorCode::ParseError,
                format!("Invalid numeric comment id in '{}'", id_attr),
            )
        })?;
        let is_uploader = id == 0;

        let author = c1
            .select(&author_sel)
            .next()
            .map(|a| normalize_inline_ws(&a.text().collect::<String>()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Anonymous".to_string());

        let c3_text = c1
            .select(&c3_sel)
            .next()
            .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
            .unwrap_or_default();
        let posted_at = extract_posted_on_timestamp(&c3_text);

        // Score is optional (uploader comment_0 has no .c5 score block)
        let score = if is_uploader {
            None
        } else {
            c1.select(&score_sel)
                .next()
                .map(|s| normalize_inline_ws(&s.text().collect::<String>()))
                .filter(|s| !s.is_empty())
        };

        let edited_at = c1
            .select(&edit_sel)
            .next()
            .map(|e| normalize_inline_ws(&e.text().collect::<String>()))
            .filter(|s| !s.is_empty());

        let plain_text = extract_safe_plain_text(c6);

        comments.push(GalleryComment {
            id,
            is_uploader,
            author,
            posted_at,
            edited_at,
            score,
            plain_text,
        });
    }

    Ok(comments)
}

/// Converts a comment DOM subtree (`.c6`) into clean plain text:
/// - `<br>` becomes `\n`
/// - `<script>`, `<style>`, `<iframe>`, `<object>` subtrees are ignored completely
/// - HTML tags are stripped; only decoded text nodes and safe link text are kept
pub fn extract_safe_plain_text(root: ElementRef<'_>) -> String {
    let mut buf = String::new();
    collect_plain_text_nodes(root, &mut buf);
    // Normalize line endings and trim outer blank lines while preserving intentional line breaks
    let lines: Vec<String> = buf
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    let mut collapsed = Vec::new();
    let mut prev_empty = false;
    for line in lines {
        if line.is_empty() {
            if !prev_empty && !collapsed.is_empty() {
                collapsed.push(String::new());
            }
            prev_empty = true;
        } else {
            collapsed.push(line);
            prev_empty = false;
        }
    }
    while collapsed.last().is_some_and(|l| l.is_empty()) {
        collapsed.pop();
    }
    collapsed.join("\n")
}

fn collect_plain_text_nodes(el: ElementRef<'_>, out: &mut String) {
    for child in el.children() {
        match child.value() {
            Node::Text(t) => {
                out.push_str(t);
            }
            Node::Element(elem) => {
                let tag = elem.name().to_ascii_lowercase();
                if matches!(
                    tag.as_str(),
                    "script" | "style" | "iframe" | "object" | "noscript"
                ) {
                    continue;
                }
                if tag == "br" {
                    out.push('\n');
                    continue;
                }
                let is_block = matches!(
                    tag.as_str(),
                    "p" | "div" | "blockquote" | "li" | "ul" | "ol"
                );
                if is_block && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if let Some(child_ref) = ElementRef::wrap(child) {
                    collect_plain_text_nodes(child_ref, out);
                }
                if is_block && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
}

fn parse_detail_tags(doc: &Html) -> BTreeMap<String, Vec<String>> {
    let mut tags: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let td_div_sel = sel("#taglist tr td div[id^=\"td_\"], #taglist a[id^=\"ta_\"]");

    for el in doc.select(&td_div_sel) {
        let raw_id = el.value().attr("id").unwrap_or("");
        let stripped = raw_id
            .strip_prefix("td_")
            .or_else(|| raw_id.strip_prefix("ta_"))
            .unwrap_or("");
        if stripped.is_empty() {
            continue;
        }
        let (ns, value) = if let Some((ns_part, val_part)) = stripped.split_once(':') {
            (ns_part.replace('_', " "), val_part.replace('_', " "))
        } else {
            ("misc".to_string(), stripped.replace('_', " "))
        };
        let entry = tags.entry(ns).or_default();
        if !entry.contains(&value) {
            entry.push(value);
        }
    }
    tags
}

fn parse_detail_thumbnails(doc: &Html, site: SiteKind) -> Result<Vec<GalleryThumbnail>, SiteError> {
    let gdt_sel = sel("#gdt");
    let Some(gdt) = doc.select(&gdt_sel).next() else {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Gallery detail HTML is missing #gdt thumbnail container",
        ));
    };

    let a_sel = sel("a[href]");
    let div_sel = sel("div");
    let img_sel = sel("img");

    let mut thumbnails = Vec::new();
    for a in gdt.select(&a_sel) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let Some((_gid, page_token, page_number)) = parse_image_page_href(href) else {
            continue;
        };

        let page_url = if href.starts_with("http://") || href.starts_with("https://") {
            href.to_string()
        } else if href.starts_with('/') {
            format!("{}{}", site.base_url(), href)
        } else {
            format!("{}/{}", site.base_url(), href)
        };

        let mut thumb_url = String::new();
        let mut width = None;
        let mut height = None;
        let mut offset_x = None;

        // Check if parent or child div has sprite style, or child img has src
        let style_source = a
            .value()
            .attr("style")
            .or_else(|| {
                a.select(&div_sel)
                    .next()
                    .and_then(|d| d.value().attr("style"))
            })
            .or_else(|| {
                a.parent()
                    .and_then(ElementRef::wrap)
                    .and_then(|p| p.value().attr("style"))
            });

        if let Some(style) = style_source {
            if let Some(u) = extract_css_url(style) {
                thumb_url = if u.starts_with('/') {
                    format!("{}{}", site.base_url(), u)
                } else {
                    u
                };
            }
            width = extract_css_px_dimension(style, "width");
            height = extract_css_px_dimension(style, "height");
            offset_x = extract_sprite_offset_x(style);
        }

        if thumb_url.is_empty() {
            if let Some(img) = a.select(&img_sel).next() {
                if let Some(src) = img.value().attr("src") {
                    thumb_url = src.to_string();
                }
            }
        }

        thumbnails.push(GalleryThumbnail {
            page_number,
            page_token,
            page_url,
            thumb_url,
            width,
            height,
            offset_x,
        });
    }

    if thumbnails.is_empty() {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Gallery detail #gdt contained zero valid page links",
        ));
    }

    Ok(thumbnails)
}

fn parse_detail_thumb_pagination(doc: &Html) -> (u32, u32) {
    let ptds_sel = sel(".ptt td.ptds a, .ptt td.ptds");
    let current = doc
        .select(&ptds_sel)
        .next()
        .map(|el| normalize_inline_ws(&el.text().collect::<String>()))
        .and_then(|t| t.parse::<u32>().ok())
        .map(|one_based| one_based.saturating_sub(1))
        .unwrap_or(0);

    let td_a_sel = sel(".ptt td a");
    let mut max_page = 1u32;
    for a in doc.select(&td_a_sel) {
        let t = normalize_inline_ws(&a.text().collect::<String>());
        if let Ok(num) = t.parse::<u32>() {
            if num > max_page {
                max_page = num;
            }
        }
    }

    (current, max_page)
}

/// Parses an image viewer HTML page (`/s/{page_token}/{gid}-{page}`),
/// extracting the direct image URL, dimensions, `nl('...')` reload key, and navigation links.
pub fn parse_image_page_html(
    html: &str,
    status: u16,
    content_type: Option<&str>,
    fallback_gid: u64,
    fallback_page: u32,
) -> Result<GalleryImagePage, SiteError> {
    classify_upstream_html(status, content_type, html)?;
    let doc = Html::parse_document(html);

    let img_sel = sel("#img");
    let Some(img) = doc.select(&img_sel).next() else {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Unknown image page HTML structure: missing #img element",
        ));
    };

    let image_url = img
        .value()
        .attr("src")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SiteError::new(
                ErrorCode::ParseError,
                "Image page #img is missing src attribute",
            )
        })?;

    if url::Url::parse(&image_url)
        .is_ok_and(|url| matches!(url.path(), "/g/509.gif" | "/img/509.gif"))
    {
        return Err(SiteError::new(
            ErrorCode::QuotaExceeded,
            "Image page returned 509 bandwidth limit image",
        ));
    }

    let style = img.value().attr("style").unwrap_or("");
    let width = extract_css_px_dimension(style, "width").unwrap_or(0);
    let height = extract_css_px_dimension(style, "height").unwrap_or(0);

    // Reload key from `#loadfail` onclick="return nl('...')"
    let loadfail_sel = sel("#loadfail");
    let reload_key = doc
        .select(&loadfail_sel)
        .next()
        .and_then(|el| el.value().attr("onclick"))
        .and_then(extract_nl_reload_key);

    // SHA1 prefix from `#i6 a[href*="f_shash="]`
    let shash_sel = sel("#i6 a[href*=\"f_shash=\"]");
    let sha1_prefix = doc
        .select(&shash_sel)
        .next()
        .and_then(|el| el.value().attr("href"))
        .and_then(|href| extract_query_param(href, "f_shash"));

    // Page counter `<div><span>1</span> / <span>24</span></div>` inside `#i2` or `.sn`
    let sn_span_sel = sel("#i2 .sn div span, .sn div span");
    let spans: Vec<u32> = doc
        .select(&sn_span_sel)
        .filter_map(|s| {
            normalize_inline_ws(&s.text().collect::<String>())
                .parse::<u32>()
                .ok()
        })
        .collect();
    let (page_number, total_pages) = if spans.len() >= 2 {
        (spans[0], spans[1])
    } else {
        (fallback_page, fallback_page)
    };

    let next_sel = sel("#next");
    let next_page_url = doc
        .select(&next_sel)
        .next()
        .and_then(|a| a.value().attr("href"))
        .filter(|h| !h.is_empty() && !h.ends_with('#'))
        .map(|s| s.to_string());

    let prev_sel = sel("#prev");
    let prev_page_url = doc
        .select(&prev_sel)
        .next()
        .and_then(|a| a.value().attr("href"))
        .filter(|h| !h.is_empty() && !h.ends_with('#'))
        .map(|s| s.to_string());

    // Gallery gid from `#i5 .sb a` if present
    let sb_a_sel = sel("#i5 .sb a");
    let gid = doc
        .select(&sb_a_sel)
        .next()
        .and_then(|a| a.value().attr("href"))
        .and_then(parse_gallery_url_gid_token)
        .map(|(g, _)| g)
        .unwrap_or(fallback_gid);

    Ok(GalleryImagePage {
        gid,
        page_number,
        total_pages,
        image_url,
        width,
        height,
        reload_key,
        sha1_prefix,
        next_page_url,
        prev_page_url,
    })
}

/// Parses the favorites page (`favorites.php`), extracting the 10 favorite categories (0..9)
/// and the gallery list page.
pub fn parse_favorites_page_html(
    html: &str,
    status: u16,
    content_type: Option<&str>,
) -> Result<FavoritesPage, SiteError> {
    classify_upstream_html(status, content_type, html)?;
    let doc = Html::parse_document(html);

    let fp_sel = sel(".nosel > .fp, div.fp");
    let div_sel = sel("div");
    let mut categories = Vec::new();

    for (idx, fp) in doc.select(&fp_sel).enumerate() {
        if categories.len() >= 10 {
            break;
        }
        // Skip the trailing "Show All Favorites" box if it has no numeric count
        let child_divs: Vec<ElementRef> = fp.select(&div_sel).collect();
        if child_divs.len() < 2 {
            continue;
        }
        let count_text = normalize_inline_ws(&child_divs[0].text().collect::<String>());
        let Ok(count) = count_text.replace(',', "").parse::<u32>() else {
            continue;
        };
        let name = child_divs
            .last()
            .map(|d| normalize_inline_ws(&d.text().collect::<String>()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Favorites {}", idx));

        categories.push(FavoriteCategoryInfo {
            favcat: categories.len() as u8,
            name,
            count,
        });
    }

    if categories.len() != 10 {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            format!(
                "Favorites page HTML must contain 10 favorite categories, found {}",
                categories.len()
            ),
        ));
    }

    let page = parse_gallery_list_html(html, status, content_type)?;

    Ok(FavoritesPage { categories, page })
}

/// Parsed state of a `gallerypopups.php?act=addfav` HTML form (`form#galpop`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FavoritePopupState {
    pub current_favcat: Option<u8>,
    pub has_favdel_option: bool,
    pub note: String,
}

/// Parses a `gallerypopups.php?act=addfav` status document (`GET`) to read back the
/// gallery's current favorite category (`0..=9`), whether the remove option (`favdel`) is present,
/// and the favorite note text.
///
/// Rejects upstream error pages (`classify_upstream_html`), explicit popup error blocks
/// (`p.br, .d p, div.errorwrap p`), documents containing `<script>` elements (such as
/// `window.opener.alert(...)` or `window.close()` responses), and any document lacking a single
/// readable `form#galpop` with `input[name="favcat"]` radios and `textarea[name="favnote"]`.
pub fn parse_favorite_popup_form_html(
    html: &str,
    status: u16,
    content_type: Option<&str>,
) -> Result<FavoritePopupState, SiteError> {
    classify_upstream_html(status, content_type, html)?;
    let doc = Html::parse_document(html);

    if let Some(msg) = extract_popup_explicit_error(&doc) {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            format!("Favorites popup returned error: {}", msg),
        ));
    }

    let script_sel = sel("script");
    if doc.select(&script_sel).next().is_some() {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Favorites popup status page contained unexpected <script> element",
        ));
    }

    parse_favorite_popup_state_from_doc(&doc).ok_or_else(|| {
        SiteError::new(
            ErrorCode::ParseError,
            "Unknown favorites popup HTML structure: missing unambiguous form#galpop with favcat inputs and favnote textarea",
        )
    })
}

fn extract_popup_explicit_error(doc: &Html) -> Option<String> {
    let err_sel = sel("p.br, .d p, div.errorwrap p");
    for el in doc.select(&err_sel) {
        let msg = normalize_inline_ws(&el.text().collect::<String>());
        if !msg.is_empty() {
            return Some(msg);
        }
    }
    None
}

fn parse_favorite_popup_state_from_doc(doc: &Html) -> Option<FavoritePopupState> {
    let form_sel = sel("form#galpop");
    let mut forms = doc.select(&form_sel);
    let form = forms.next()?;
    if forms.next().is_some() {
        return None;
    }

    let radio_sel = sel("input[name=\"favcat\"]");
    let mut has_any_favcat_input = false;
    let mut checked_favcat_count = 0usize;
    let mut current_favcat = None;
    let mut has_favdel_option = false;

    for input in form.select(&radio_sel) {
        has_any_favcat_input = true;
        let val = input.value().attr("value").unwrap_or("").trim();
        let is_checked = input.value().attr("checked").is_some();
        if val == "favdel" {
            has_favdel_option = true;
            if is_checked {
                return None;
            }
        } else if let Ok(cat) = val.parse::<u8>() {
            if cat > 9 {
                return None;
            }
            if is_checked {
                checked_favcat_count += 1;
                current_favcat = Some(cat);
            }
        } else {
            return None;
        }
    }

    if !has_any_favcat_input || checked_favcat_count > 1 {
        return None;
    }

    // Consistency between checked category and delete radio presence:
    // A favorited gallery has `current_favcat = Some(0..=9)` and `has_favdel_option = true`;
    // an unfavorited gallery has `current_favcat = None` and `has_favdel_option = false`.
    if current_favcat.is_some() != has_favdel_option {
        return None;
    }

    let note_sel = sel("textarea[name=\"favnote\"]");
    let mut notes = form.select(&note_sel);
    let note_el = notes.next()?;
    if notes.next().is_some() {
        return None;
    }
    let note = note_el.text().collect::<String>().trim().to_string();

    Some(FavoritePopupState {
        current_favcat,
        has_favdel_option,
        note,
    })
}

/// Verifies whether a parsed `FavoritePopupState` (`<form id="galpop">`) read back from an
/// independent `GET` matches the requested favorite state:
/// - For `set_favorite` (`expected_favcat = Some(cat)`): `state.current_favcat` must equal `Some(cat)`,
///   `state.has_favdel_option` must be `true`, and when `expected_note` is `Some(exp_n)`
///   (including `Some("")` when clearing a note), `state.note` MUST exactly equal `exp_n.trim()`.
/// - For `remove_favorite` (`expected_favcat = None`): `state.current_favcat` must be `None`,
///   `state.has_favdel_option` must be `false`, and `state.note` must equal
///   `expected_note.unwrap_or("").trim()`.
pub fn verify_favorite_popup_state_matches(
    state: &FavoritePopupState,
    expected_favcat: Option<u8>,
    expected_note: Option<&str>,
) -> bool {
    match expected_favcat {
        Some(target_cat) => {
            if state.current_favcat != Some(target_cat) || !state.has_favdel_option {
                return false;
            }
            if let Some(exp_n) = expected_note {
                if state.note != exp_n.trim() {
                    return false;
                }
            }
            true
        }
        None => {
            if state.current_favcat.is_some() || state.has_favdel_option {
                return false;
            }
            let exp_n = expected_note.unwrap_or("").trim();
            state.note == exp_n
        }
    }
}

/// Inspects the direct HTML response to a `POST /gallerypopups.php?gid={gid}&t={token}&act=addfav`
/// ONLY to detect explicit upstream rejections (`classify_upstream_html` or explicit error blocks
/// `p.br, .d p, div.errorwrap p`).
///
/// The `POST` response alone NEVER confirms favorite persistence (an echoed `<form id="galpop">`
/// or `<script>` in the `POST` body is not sufficient); callers MUST perform an independent
/// same-session `GET /gallerypopups.php?gid={gid}&t={token}&act=addfav` readback to verify the
/// server's persisted `FavoritePopupState`.
pub fn inspect_favorites_post_response_for_rejection(
    html: &str,
    status: u16,
    content_type: Option<&str>,
) -> Result<(), SiteError> {
    classify_upstream_html(status, content_type, html)
        .map_err(|e| SiteError::uncertain(e.code, e.message))?;
    let doc = Html::parse_document(html);

    if let Some(msg) = extract_popup_explicit_error(&doc) {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            format!("Favorites popup returned error: {}", msg),
        ));
    }

    Ok(())
}

/// Parses and validates the JSON response from `api.php` `method="rategallery"`.
/// Rejects login HTML, malformed JSON, upstream error payloads, and missing fields.
pub fn parse_rating_response_body(
    body: &str,
    status: u16,
    content_type: Option<&str>,
) -> Result<RatingSubmitResult, SiteError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(SiteError::new(
            ErrorCode::ExAccessDenied,
            "Rating API returned an empty response body",
        ));
    }

    // If upstream returned an HTML page (e.g. login page, Cloudflare challenge, ban text), classify it
    if trimmed.starts_with('<')
        || trimmed.starts_with("Your IP")
        || trimmed.starts_with("This IP")
        || content_type.is_some_and(|ct| ct.to_ascii_lowercase().contains("text/html"))
    {
        classify_upstream_html(status, content_type, trimmed)?;
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Rating API returned HTML instead of JSON",
        ));
    }

    if status == 401 || status == 403 {
        return Err(SiteError::new(
            ErrorCode::AuthRequired,
            format!("Rating API returned HTTP {}", status),
        ));
    }
    if status >= 400 {
        return Err(SiteError::new(
            ErrorCode::NetworkError,
            format!("Rating API returned HTTP {}", status),
        ));
    }

    let val: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
        SiteError::new(
            ErrorCode::ParseError,
            format!("Rating API returned invalid JSON: {}", e),
        )
    })?;

    if let Some(err_msg) = val.get("error").and_then(|v| v.as_str()) {
        let lower = err_msg.to_ascii_lowercase();
        let code = if lower.contains("login") || lower.contains("key") || lower.contains("uid") {
            ErrorCode::AuthRequired
        } else {
            ErrorCode::InvalidRequest
        };
        return Err(SiteError::new(
            code,
            format!("Rating API error: {}", err_msg),
        ));
    }

    let rating_avg = val
        .get("rating_avg")
        .and_then(value_to_f64)
        .ok_or_else(|| {
            SiteError::new(
                ErrorCode::ParseError,
                "Rating API response missing 'rating_avg'",
            )
        })?;

    let rating_usr = val
        .get("rating_usr")
        .and_then(value_to_f64)
        .ok_or_else(|| {
            SiteError::new(
                ErrorCode::ParseError,
                "Rating API response missing 'rating_usr'",
            )
        })?;

    let rating_cnt = val
        .get("rating_cnt")
        .and_then(value_to_u32)
        .ok_or_else(|| {
            SiteError::new(
                ErrorCode::ParseError,
                "Rating API response missing 'rating_cnt'",
            )
        })?;

    Ok(RatingSubmitResult {
        rating_avg,
        rating_usr,
        rating_cnt,
    })
}

fn value_to_f64(v: &serde_json::Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
}

fn value_to_u32(v: &serde_json::Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| v.as_str().and_then(|s| s.parse::<u32>().ok()))
}

/// Statically extracts `gid`, `token`, `apiuid`, and `apikey` from the inline `<script>` block
/// on a gallery detail page without evaluating JavaScript.
pub fn extract_detail_script_vars(
    html: &str,
) -> (Option<u64>, Option<String>, Option<u64>, Option<String>) {
    let gid = extract_js_var_u64(html, "gid");
    let token = extract_js_var_string(html, "token");
    let apiuid = extract_js_var_u64(html, "apiuid");
    let apikey = extract_js_var_string(html, "apikey");
    (gid, token, apiuid, apikey)
}

fn extract_js_var_u64(html: &str, var_name: &str) -> Option<u64> {
    let pattern = format!("var {}", var_name);
    let mut search_from = 0;
    while let Some(idx) = html[search_from..].find(&pattern) {
        let abs = search_from + idx + pattern.len();
        let rest = html[abs..].trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            let val_part = after_eq.trim_start();
            let end = val_part
                .find(|c: char| !c.is_ascii_digit() && c != '-')
                .unwrap_or(val_part.len());
            let token_str = &val_part[..end];
            if let Ok(num) = token_str.parse::<u64>() {
                if num > 0 {
                    return Some(num);
                }
            }
        }
        search_from = abs;
    }
    None
}

fn extract_js_var_string(html: &str, var_name: &str) -> Option<String> {
    let pattern = format!("var {}", var_name);
    let mut search_from = 0;
    while let Some(idx) = html[search_from..].find(&pattern) {
        let abs = search_from + idx + pattern.len();
        let rest = html[abs..].trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            let val_part = after_eq.trim_start();
            if let Some(stripped) = val_part.strip_prefix('"') {
                if let Some(end_q) = stripped.find('"') {
                    let s = &stripped[..end_q];
                    if !s.is_empty() {
                        return Some(s.to_string());
                    }
                }
            } else if let Some(stripped) = val_part.strip_prefix('\'') {
                if let Some(end_q) = stripped.find('\'') {
                    let s = &stripped[..end_q];
                    if !s.is_empty() {
                        return Some(s.to_string());
                    }
                }
            }
        }
        search_from = abs;
    }
    None
}

/// Parses personal rating from `#rating_image` ONLY when an explicit user-rated class
/// (`irg`, `irb`, `irr`, `iry`) is present alongside `ir`.
/// If only `class="ir"` is present (unrated average display) or offsets cannot be verified,
/// returns `None` rather than guessing.
fn parse_user_rating_from_rating_image(el: ElementRef<'_>) -> Option<f64> {
    let classes: Vec<&str> = el.value().classes().collect();
    let has_user_rated_class = classes
        .iter()
        .any(|&c| matches!(c, "irg" | "irb" | "irr" | "iry"));
    if !has_user_rated_class {
        return None;
    }
    let style = el.value().attr("style")?;
    parse_star_style_rating(style)
}

/// Parses E-Hentai star sprite `background-position: -16px -1px` into `0.5..=5.0`.
pub fn parse_star_style_rating(style: &str) -> Option<f64> {
    let lower = style.to_ascii_lowercase();
    let pos_idx = lower.find("background-position")?;
    let after_colon = &lower[pos_idx..];
    let colon_idx = after_colon.find(':')?;
    let val_slice = &after_colon[colon_idx + 1..];
    let end_semi = val_slice.find(';').unwrap_or(val_slice.len());
    let coords = &val_slice[..end_semi];

    let mut px_vals = Vec::new();
    for token in coords.split_whitespace() {
        if let Some(num_str) = token.strip_suffix("px") {
            if let Ok(n) = num_str.parse::<i32>() {
                px_vals.push(n);
            }
        } else if token == "0" {
            px_vals.push(0);
        }
    }

    if px_vals.len() < 2 {
        return None;
    }

    let x = px_vals[0];
    let y = px_vals[1];

    let mut rating = 5.0 - ((-x as f64) / 16.0);
    if y <= -14 {
        rating -= 0.5;
    }
    if (0.5..=5.0).contains(&rating) {
        Some(rating)
    } else {
        None
    }
}

fn parse_average_rating_label(text: &str) -> Option<f64> {
    // e.g. "Average: 4.76" or "Not Yet Rated"
    let after = text.strip_prefix("Average:")?.trim();
    after.parse::<f64>().ok()
}

fn parse_favorite_count_text(text: &str) -> u32 {
    let trimmed = text.trim();
    if trimmed.eq_ignore_ascii_case("never") || trimmed.is_empty() {
        0
    } else if trimmed.eq_ignore_ascii_case("once") {
        1
    } else {
        trimmed
            .split_whitespace()
            .next()
            .and_then(|s| s.replace(',', "").parse::<u32>().ok())
            .unwrap_or(0)
    }
}

fn parse_favorite_slot_from_sprite_offset(style: &str) -> Option<u8> {
    // e.g. "background-position:0px -2px" -> (offset - 2) / 19
    let lower = style.to_ascii_lowercase();
    let idx = lower.find("background-position")?;
    let rest = &lower[idx..];
    let colon = rest.find(':')?;
    let coords = &rest[colon + 1..];
    let mut px_vals = Vec::new();
    for part in coords.split(|c: char| c.is_whitespace() || c == ';') {
        if let Some(num_s) = part.strip_suffix("px") {
            if let Ok(n) = num_s.parse::<i32>() {
                px_vals.push(n);
            }
        }
    }
    if px_vals.len() >= 2 {
        let y_abs = px_vals[1].abs();
        if y_abs >= 2 {
            let slot = (y_abs - 2) / 19;
            if (0..=9).contains(&slot) {
                return Some(slot as u8);
            }
        }
    }
    None
}

fn parse_favorite_slot_from_border_color(style: &str) -> Option<u8> {
    let lower = style.to_ascii_lowercase();
    let idx = lower.find("border-color:#")?;
    let hex = &lower[idx + "border-color:#".len()..];
    if hex.len() < 3 {
        return None;
    }
    match &hex[..3] {
        "000" => Some(0),
        "f00" => Some(1),
        "fa0" => Some(2),
        "dd0" => Some(3),
        "080" => Some(4),
        "9f4" => Some(5),
        "4bf" => Some(6),
        "00f" => Some(7),
        "508" => Some(8),
        "e8e" => Some(9),
        _ => None,
    }
}

pub fn parse_gallery_url_gid_token(href: &str) -> Option<(u64, String)> {
    // Matches `/g/{gid}/{token}` or `https://e-hentai.org/g/{gid}/{token}/`
    let g_idx = href.find("/g/")?;
    let after = &href[g_idx + 3..];
    let mut parts = after.split('/').filter(|s| !s.is_empty());
    let gid_str = parts.next()?;
    let token_raw = parts.next()?;
    let token = token_raw.split('?').next()?.split('#').next()?;
    let gid = gid_str.parse::<u64>().ok()?;
    if token.len() == 10 && token.chars().all(|c| c.is_ascii_hexdigit()) {
        Some((gid, token.to_ascii_lowercase()))
    } else {
        None
    }
}

pub fn parse_image_page_href(href: &str) -> Option<(u64, String, u32)> {
    // Matches `/s/{page_token}/{gid}-{page}`
    let s_idx = href.find("/s/")?;
    let after = &href[s_idx + 3..];
    let mut parts = after.split('/').filter(|s| !s.is_empty());
    let page_token = parts.next()?.to_ascii_lowercase();
    if page_token.len() != 10 || !page_token.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let gid_page_raw = parts.next()?;
    let gid_page = gid_page_raw.split('?').next()?.split('#').next()?;
    let (gid_str, page_str) = gid_page.split_once('-')?;
    let gid = gid_str.parse::<u64>().ok()?;
    let page = page_str.parse::<u32>().ok()?;
    Some((gid, page_token, page))
}

fn extract_css_url(style: &str) -> Option<String> {
    let idx = style.find("url(")?;
    let rest = &style[idx + 4..];
    let end = rest.find(')')?;
    let raw = rest[..end].trim().trim_matches('"').trim_matches('\'');
    if raw.is_empty() {
        None
    } else {
        Some(raw.to_string())
    }
}

fn extract_css_px_dimension(style: &str, prop: &str) -> Option<u32> {
    let lower = style.to_ascii_lowercase();
    for decl in lower.split(';') {
        let trimmed = decl.trim();
        if let Some(after) = trimmed.strip_prefix(prop) {
            let after_colon = after.trim_start().strip_prefix(':')?.trim();
            let num_str = after_colon.strip_suffix("px")?.trim();
            return num_str.parse::<u32>().ok();
        }
    }
    None
}

fn extract_sprite_offset_x(style: &str) -> Option<i32> {
    let idx = style.find(')')?;
    let after_url = &style[idx + 1..];
    for token in after_url.split(|c: char| c.is_whitespace() || c == ';') {
        if let Some(px) = token.strip_suffix("px") {
            if let Ok(val) = px.parse::<i32>() {
                return Some(val);
            }
        }
    }
    None
}

fn extract_nl_reload_key(onclick: &str) -> Option<String> {
    let idx = onclick.find("nl(")?;
    let rest = &onclick[idx + 3..];
    let end = rest.find(')')?;
    let inner = rest[..end].trim().trim_matches('\'').trim_matches('"');
    if inner.is_empty() {
        None
    } else {
        Some(inner.to_string())
    }
}

fn extract_query_param(url_or_href: &str, key: &str) -> Option<String> {
    let q_idx = url_or_href.find('?')?;
    let query = &url_or_href[q_idx + 1..];
    let query_no_hash = query.split('#').next().unwrap_or(query);
    for pair in query_no_hash.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key && !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn extract_posted_on_timestamp(c3_text: &str) -> String {
    // e.g. "Posted on 18 October 2026, 14:22 by: author"
    let stripped = c3_text.strip_prefix("Posted on ").unwrap_or(c3_text);
    if let Some((ts, _by)) = stripped.split_once(" by:") {
        ts.trim().to_string()
    } else {
        stripped.trim().to_string()
    }
}

fn normalize_inline_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

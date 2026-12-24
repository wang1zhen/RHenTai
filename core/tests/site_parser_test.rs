mod fixtures;

use fixtures::{
    COMMENT_POST_ERROR_TOO_SHORT_HTML, ERROR_CAPTCHA_HTML, ERROR_CONTENT_WARNING_HTML,
    ERROR_GALLERY_REMOVED_HTML, ERROR_IP_BANNED_HTML, ERROR_LOGIN_REQUIRED_HTML,
    ERROR_QUOTA_EXCEEDED_HTML, FAVORITES_PAGE_HTML,
    FAVORITE_POPUP_APPLIED_CAT3_EMPTY_NOTE_FORM_HTML, FAVORITE_POPUP_APPLIED_CAT3_FORM_HTML,
    FAVORITE_POPUP_APPLIED_CAT3_FORM_WITH_ALERT_SCRIPT_HTML,
    FAVORITE_POPUP_CLOSE_SCRIPT_WITH_FAILURE_TEXT_HTML, FAVORITE_POPUP_EXPLICIT_ERROR_HTML,
    FAVORITE_POPUP_HELPER_CLOSE_FUNCTION_HTML, FAVORITE_POPUP_OPENER_ALERT_FAILURE_SCRIPT_HTML,
    FAVORITE_POPUP_REMOVED_FORM_HTML, FAVORITE_POPUP_SUCCESS_HTML,
    FAVORITE_POPUP_UNAPPLIED_EDIT_FORM_HTML, FAVORITE_POPUP_UNKNOWN_OPENER_CALL_SCRIPT_HTML,
    FAVORITE_POPUP_UNKNOWN_TEXT_HTML, GALLERY_DETAIL_AFTER_APPENDED_COMMENT_HTML,
    GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML, GALLERY_DETAIL_BEFORE_APPENDED_COMMENT_HTML,
    GALLERY_DETAIL_RATED_WITH_COMMENTS, GALLERY_DETAIL_UNRATED, GALLERY_LIST_COMPACT_PAGE_1,
    GALLERY_LIST_EMPTY_RESULTS, GALLERY_LIST_LAST_PAGE, IMAGE_VIEWER_PAGE_HTML,
    UNKNOWN_STRUCTURE_HTML,
};
use rhentai_core::site::{
    extract_user_comment_snapshot_html, inspect_favorites_post_response_for_rejection,
    parse_favorite_popup_form_html, parse_favorites_page_html, parse_gallery_comments_html,
    parse_gallery_detail_html, parse_gallery_list_html, parse_image_page_html,
    parse_rating_response_body, validate_comment_post_response_html, validate_url_for_purpose,
    verify_favorite_popup_state_matches, CookieJar, FavoritePopupState, RequestPurpose, SiteKind,
    StoredCookie,
};
use rhentai_core::{redact_sensitive, ErrorCode};
use url::Url;

#[test]
fn parses_gallery_list_pagination_last_page_and_empty_results() {
    let page1 = parse_gallery_list_html(GALLERY_LIST_COMPACT_PAGE_1, 200, Some("text/html"))
        .expect("page 1 should parse");
    assert_eq!(page1.items.len(), 2);
    assert_eq!(page1.next_cursor.as_deref(), Some("2000002"));
    assert_eq!(page1.prev_cursor.as_deref(), Some("2000001"));
    assert_eq!(page1.total_text.as_deref(), Some("Found 42 results."));

    let first = &page1.items[0];
    assert_eq!(first.gid, 2000001);
    assert_eq!(first.token, "abcdef0123");
    assert_eq!(first.title, "Synthetic Manga Alpha");
    assert_eq!(first.category, "Manga");
    assert_eq!(first.page_count, Some(24));
    assert_eq!(first.rating, 4.0);
    assert_eq!(first.favorite_slot, Some(1));
    assert_eq!(first.favorite_name.as_deref(), Some("Favorites 1"));
    assert_eq!(first.uploader.as_deref(), Some("synth_author_1"));
    assert!(first.tags.contains(&"language:english".to_string()));

    let second = &page1.items[1];
    assert_eq!(second.gid, 2000002);
    assert_eq!(second.token, "123456789a");
    assert_eq!(second.rating, 4.5);

    // Last page: prev_cursor exists, next_cursor is None
    let last_page = parse_gallery_list_html(GALLERY_LIST_LAST_PAGE, 200, Some("text/html"))
        .expect("last page should parse");
    assert_eq!(last_page.items.len(), 1);
    assert_eq!(last_page.prev_cursor.as_deref(), Some("2000005"));
    assert!(last_page.next_cursor.is_none());

    // Explicit empty search result ("No hits found")
    let empty_page = parse_gallery_list_html(GALLERY_LIST_EMPTY_RESULTS, 200, Some("text/html"))
        .expect("explicit empty result should parse");
    assert!(empty_page.items.is_empty());
    assert!(empty_page.next_cursor.is_none());
}

#[test]
fn parses_gallery_detail_tags_thumbnails_ratings_comments_and_script_vars() {
    let parsed = parse_gallery_detail_html(
        GALLERY_DETAIL_RATED_WITH_COMMENTS,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
    )
    .expect("gallery detail should parse");

    // Inline script vars extracted without JS eval
    assert_eq!(parsed.apiuid, Some(889900));
    assert_eq!(parsed.apikey.as_deref(), Some("synth_secret_apikey_778899"));

    let detail = &parsed.detail;
    assert_eq!(detail.gid, 3000101);
    assert_eq!(detail.token, "a1b2c3d4e5");
    assert_eq!(detail.title, "Synthetic Gallery Detail Title");
    assert_eq!(
        detail.title_jpn.as_deref(),
        Some("合成ギャラリー詳細タイトル")
    );
    assert_eq!(detail.category, "Manga");
    assert_eq!(detail.page_count, 42);
    assert_eq!(detail.rating_avg, 4.65);
    assert_eq!(detail.rating_count, 56);
    // #rating_image has class "ir irb" and -16px -21px -> 3.5 stars
    assert_eq!(detail.rating_user, Some(3.5));
    assert_eq!(detail.favorite_count, 128);
    assert_eq!(detail.favorite_slot, Some(1));
    assert_eq!(detail.favorite_name.as_deref(), Some("Favorites 1"));
    assert_eq!(detail.current_thumb_page, 0);
    assert_eq!(detail.total_thumb_pages, 3);

    // Ensure serialized detail JSON sent to renderer NEVER contains apikey
    let serialized_detail = serde_json::to_string(detail).unwrap();
    assert!(!serialized_detail.contains("synth_secret_apikey_778899"));
    assert!(!serialized_detail.contains("apikey"));

    // Tags
    assert_eq!(
        detail.tags.get("language").unwrap(),
        &vec!["english".to_string(), "translated".to_string()]
    );
    assert_eq!(
        detail.tags.get("artist").unwrap(),
        &vec!["synth artist one".to_string()]
    );

    // Thumbnails
    assert_eq!(detail.thumbnails.len(), 2);
    assert_eq!(detail.thumbnails[0].page_number, 1);
    assert_eq!(detail.thumbnails[0].page_token, "1111111111");
    assert_eq!(detail.thumbnails[0].offset_x, Some(0));
    assert_eq!(detail.thumbnails[1].page_number, 2);
    assert_eq!(detail.thumbnails[1].offset_x, Some(-200));

    // Comments: uploader comment_0 (no score), normal comment with score & edit time, missing author/score comment, plain text stripped of <script>/<style>
    assert_eq!(detail.comments.len(), 3);

    let c0 = &detail.comments[0];
    assert_eq!(c0.id, 0);
    assert!(c0.is_uploader);
    assert_eq!(c0.author, "synth_uploader");
    assert!(c0.score.is_none());
    assert!(c0
        .plain_text
        .contains("Uploader note line 1.\nLine 2 with bold text"));
    assert!(!c0.plain_text.contains("<script>"));
    assert!(!c0.plain_text.contains("alert"));
    assert!(!c0.plain_text.contains("<b>"));

    let c1 = &detail.comments[1];
    assert_eq!(c1.id, 501);
    assert!(!c1.is_uploader);
    assert_eq!(c1.author, "reader_alice");
    assert_eq!(c1.score.as_deref(), Some("+12"));
    assert_eq!(c1.edited_at.as_deref(), Some("11 October 2026, 10:00"));
    assert_eq!(
        c1.plain_text,
        "Great translation!\n\nThanks for sharing & uploading."
    );

    let c2 = &detail.comments[2];
    assert_eq!(c2.id, 502);
    assert_eq!(c2.author, "Anonymous");
    assert!(c2.score.is_none());
    assert_eq!(
        c2.plain_text,
        "Comment with missing author link and no score span."
    );
}

#[test]
fn unrated_gallery_detail_returns_null_user_rating_without_guessing() {
    let parsed = parse_gallery_detail_html(
        GALLERY_DETAIL_UNRATED,
        200,
        Some("text/html"),
        3000102,
        "b2c3d4e5f6",
        SiteKind::Eh,
    )
    .expect("unrated detail should parse");

    assert_eq!(parsed.detail.rating_avg, 4.0);
    assert_eq!(parsed.detail.rating_count, 10);
    // #rating_image only has `class="ir"` (no irb/irg/irr/iry) -> must be None
    assert_eq!(parsed.detail.rating_user, None);
    assert_eq!(parsed.apiuid, None);
    assert_eq!(parsed.apikey, None);
}

#[test]
fn parses_image_viewer_page_and_reload_key() {
    let img_page =
        parse_image_page_html(IMAGE_VIEWER_PAGE_HTML, 200, Some("text/html"), 3000101, 2)
            .expect("image page should parse");

    assert_eq!(img_page.gid, 3000101);
    assert_eq!(img_page.page_number, 2);
    assert_eq!(img_page.total_pages, 42);
    assert_eq!(
        img_page.image_url,
        "https://abc1234.hath.network/h/99887766/3000101-2.jpg"
    );
    assert_eq!(img_page.width, 1120);
    assert_eq!(img_page.height, 1600);
    assert_eq!(img_page.reload_key.as_deref(), Some("98765-43210"));
    assert_eq!(
        img_page.sha1_prefix.as_deref(),
        Some("0123456789abcdef0123456789abcdef01234567")
    );
    assert_eq!(
        img_page.prev_page_url.as_deref(),
        Some("https://e-hentai.org/s/1111111111/3000101-1")
    );
    assert_eq!(
        img_page.next_page_url.as_deref(),
        Some("https://e-hentai.org/s/3333333333/3000101-3")
    );
}

#[test]
fn parses_favorites_page_ten_categories_and_separates_popup_state_from_post_rejection() {
    let favs = parse_favorites_page_html(FAVORITES_PAGE_HTML, 200, Some("text/html"))
        .expect("favorites page should parse");
    assert_eq!(favs.categories.len(), 10);
    assert_eq!(favs.categories[0].favcat, 0);
    assert_eq!(favs.categories[0].count, 12);
    assert_eq!(favs.categories[1].favcat, 1);
    assert_eq!(favs.categories[1].name, "MangaRead");
    assert_eq!(favs.categories[9].favcat, 9);
    assert_eq!(favs.categories[9].name, "BestOf");
    assert_eq!(favs.page.items.len(), 1);

    // 1. Pure status parser (`parse_favorite_popup_form_html`) parses GET status form (`favcat=3`, `note="synth note"`)
    let state_cat3 = parse_favorite_popup_form_html(
        FAVORITE_POPUP_APPLIED_CAT3_FORM_HTML,
        200,
        Some("text/html"),
    )
    .expect("clean GET popup status form should parse");
    assert_eq!(
        state_cat3,
        FavoritePopupState {
            current_favcat: Some(3),
            has_favdel_option: true,
            note: "synth note".to_string(),
        }
    );
    assert!(verify_favorite_popup_state_matches(
        &state_cat3,
        Some(3),
        Some("synth note")
    ));
    assert!(!verify_favorite_popup_state_matches(
        &state_cat3,
        Some(3),
        Some("")
    ));
    assert!(!verify_favorite_popup_state_matches(
        &state_cat3,
        Some(1),
        Some("synth note")
    ));
    assert!(!verify_favorite_popup_state_matches(
        &state_cat3,
        None,
        Some("")
    ));

    // 1b. Empty note (`expected_note = Some("")`) matches only when `<textarea name="favnote"></textarea>` is empty
    let state_cat3_empty_note = parse_favorite_popup_form_html(
        FAVORITE_POPUP_APPLIED_CAT3_EMPTY_NOTE_FORM_HTML,
        200,
        Some("text/html"),
    )
    .expect("clean GET popup status form with empty note should parse");
    assert_eq!(state_cat3_empty_note.current_favcat, Some(3));
    assert!(state_cat3_empty_note.has_favdel_option);
    assert_eq!(state_cat3_empty_note.note, "");
    assert!(verify_favorite_popup_state_matches(
        &state_cat3_empty_note,
        Some(3),
        Some("")
    ));
    assert!(!verify_favorite_popup_state_matches(
        &state_cat3_empty_note,
        Some(3),
        Some("synth note")
    ));

    // 2. Unfavorited GET status form (`current_favcat=None`, `has_favdel_option=false`, empty note)
    let state_removed =
        parse_favorite_popup_form_html(FAVORITE_POPUP_REMOVED_FORM_HTML, 200, Some("text/html"))
            .expect("clean unfavorited GET popup status form should parse");
    assert_eq!(
        state_removed,
        FavoritePopupState {
            current_favcat: None,
            has_favdel_option: false,
            note: String::new(),
        }
    );
    assert!(verify_favorite_popup_state_matches(
        &state_removed,
        None,
        Some("")
    ));
    assert!(!verify_favorite_popup_state_matches(
        &state_removed,
        Some(3),
        Some("synth note")
    ));

    // 3. Stale/old state (`favcat=1`, `note="old note"`) parses as `Some(1)`, which does NOT match `Some(3)` or `None`
    let state_cat1 = parse_favorite_popup_form_html(
        FAVORITE_POPUP_UNAPPLIED_EDIT_FORM_HTML,
        200,
        Some("text/html"),
    )
    .expect("clean GET popup status form for cat 1 should parse");
    assert_eq!(state_cat1.current_favcat, Some(1));
    assert!(state_cat1.has_favdel_option);
    assert_eq!(state_cat1.note, "old note");
    assert!(!verify_favorite_popup_state_matches(
        &state_cat1,
        Some(3),
        Some("synth note")
    ));
    assert!(!verify_favorite_popup_state_matches(
        &state_cat1,
        None,
        Some("")
    ));

    // 4. `parse_favorite_popup_form_html` rejects explicit errors, script-bearing documents
    // (including a `<form id="galpop">` followed by `<script>window.opener.alert("Favorites update failed");window.close();</script>`),
    // script-only documents, and unknown HTML structures.
    for invalid_status_html in [
        FAVORITE_POPUP_EXPLICIT_ERROR_HTML,
        FAVORITE_POPUP_APPLIED_CAT3_FORM_WITH_ALERT_SCRIPT_HTML,
        FAVORITE_POPUP_OPENER_ALERT_FAILURE_SCRIPT_HTML,
        FAVORITE_POPUP_UNKNOWN_OPENER_CALL_SCRIPT_HTML,
        FAVORITE_POPUP_SUCCESS_HTML,
        FAVORITE_POPUP_HELPER_CLOSE_FUNCTION_HTML,
        FAVORITE_POPUP_CLOSE_SCRIPT_WITH_FAILURE_TEXT_HTML,
        FAVORITE_POPUP_UNKNOWN_TEXT_HTML,
    ] {
        let err = parse_favorite_popup_form_html(invalid_status_html, 200, Some("text/html"))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ParseError);
    }

    // 5. `inspect_favorites_post_response_for_rejection` rejects explicit errors (`p.br`),
    // while non-error POST bodies return `Ok(())` so caller must proceed to independent GET readback.
    let explicit_post_err = inspect_favorites_post_response_for_rejection(
        FAVORITE_POPUP_EXPLICIT_ERROR_HTML,
        200,
        Some("text/html"),
    )
    .unwrap_err();
    assert_eq!(explicit_post_err.code, ErrorCode::ParseError);
    assert!(!explicit_post_err.uncertain_outcome);
}

#[test]
fn validates_comment_post_response_requiring_user_comment_evidence() {
    // Baseline 0: User `777001` has no prior comments on `GALLERY_DETAIL_RATED_WITH_COMMENTS`
    let empty_user_baseline = extract_user_comment_snapshot_html(
        GALLERY_DETAIL_RATED_WITH_COMMENTS,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        Some("777001"),
    )
    .expect("baseline extraction should succeed");
    assert!(empty_user_baseline.entries.is_empty());

    // 1. Detail page containing a newly created comment (`comment_503`) by current user (`777001` / `[Edit]`) succeeds
    let after_new = validate_comment_post_response_html(
        GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        "This is a valid comment with more than 10 chars!",
        Some("777001"),
        &empty_user_baseline,
    )
    .expect("detail page with new user comment should succeed against empty baseline");
    assert_eq!(after_new.len(), 4);

    // 2. Detail page where upstream appended to the current user's existing comment (`comment_501`)
    // compared against the pre-POST baseline (`GALLERY_DETAIL_BEFORE_APPENDED_COMMENT_HTML`) succeeds
    let before_append_baseline = extract_user_comment_snapshot_html(
        GALLERY_DETAIL_BEFORE_APPENDED_COMMENT_HTML,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        Some("777001"),
    )
    .expect("pre-append baseline should parse");
    assert_eq!(before_append_baseline.entries.len(), 1);
    assert_eq!(before_append_baseline.entries[0].id, 501);

    let after_append = validate_comment_post_response_html(
        GALLERY_DETAIL_AFTER_APPENDED_COMMENT_HTML,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        "Appended follow-up note after initial review.",
        Some("777001"),
        &before_append_baseline,
    )
    .expect("detail page with genuinely appended user comment should succeed");
    assert_eq!(after_append.len(), 3);

    // 3. Re-submitting the exact same text when the user ALREADY had that comment before POST
    // and the returned page is unchanged MUST fail with `WriteUncertain` (`uncertain_outcome = true`)
    let already_has_new_baseline = extract_user_comment_snapshot_html(
        GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        Some("777001"),
    )
    .unwrap();
    let duplicate_unchanged_err = validate_comment_post_response_html(
        GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        "This is a valid comment with more than 10 chars!",
        Some("777001"),
        &already_has_new_baseline,
    )
    .unwrap_err();
    assert_eq!(duplicate_unchanged_err.code, ErrorCode::WriteUncertain);
    assert!(duplicate_unchanged_err.uncertain_outcome);

    // 4. Submitting a >=10-char substring of an existing user comment when the returned page did not
    // actually change MUST fail with `WriteUncertain` (no `contains()` self-certification on old comment!)
    let substring_on_unchanged_err = validate_comment_post_response_html(
        GALLERY_DETAIL_BEFORE_APPENDED_COMMENT_HTML,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        "comment from current user",
        Some("777001"),
        &before_append_baseline,
    )
    .unwrap_err();
    assert_eq!(substring_on_unchanged_err.code, ErrorCode::WriteUncertain);
    assert!(substring_on_unchanged_err.uncertain_outcome);

    // Even if `comment_501` was new, a substring that is not the full comment text must not match
    let substring_on_new_err = validate_comment_post_response_html(
        GALLERY_DETAIL_AFTER_NEW_COMMENT_HTML,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        "valid comment with more than 10",
        Some("777001"),
        &empty_user_baseline,
    )
    .unwrap_err();
    assert_eq!(substring_on_new_err.code, ErrorCode::WriteUncertain);
    assert!(substring_on_new_err.uncertain_outcome);

    // 5. Unchanged old detail page lacking the submitted comment returns `WriteUncertain`
    let stale_err = validate_comment_post_response_html(
        GALLERY_DETAIL_RATED_WITH_COMMENTS,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        "This is a valid comment with more than 10 chars!",
        Some("777001"),
        &empty_user_baseline,
    )
    .unwrap_err();
    assert_eq!(stale_err.code, ErrorCode::WriteUncertain);
    assert!(stale_err.uncertain_outcome);

    // 6. Another author's comment (`reader_alice`, `showuser=2002`, no `[Edit]`) MUST NOT be accepted
    // whether `expected_member_id` is `Some("777001")` OR `None` (no fallback to arbitrary author text!)
    let other_user_err = validate_comment_post_response_html(
        GALLERY_DETAIL_RATED_WITH_COMMENTS,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        "Great translation!\n\nThanks for sharing & uploading.",
        Some("777001"),
        &empty_user_baseline,
    )
    .unwrap_err();
    assert_eq!(other_user_err.code, ErrorCode::WriteUncertain);
    assert!(other_user_err.uncertain_outcome);

    let no_member_id_other_author_err = validate_comment_post_response_html(
        GALLERY_DETAIL_RATED_WITH_COMMENTS,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        "Great translation!\n\nThanks for sharing & uploading.",
        None,
        &empty_user_baseline,
    )
    .unwrap_err();
    assert_eq!(
        no_member_id_other_author_err.code,
        ErrorCode::WriteUncertain
    );
    assert!(no_member_id_other_author_err.uncertain_outcome);

    // 7. Explicit `p.br` rejection page returns `CommentRejected` (definite rejection, not uncertain)
    let post_err = validate_comment_post_response_html(
        COMMENT_POST_ERROR_TOO_SHORT_HTML,
        200,
        Some("text/html"),
        3000101,
        "a1b2c3d4e5",
        SiteKind::Eh,
        "short",
        Some("777001"),
        &empty_user_baseline,
    )
    .unwrap_err();
    assert_eq!(post_err.code, ErrorCode::CommentRejected);
    assert!(!post_err.uncertain_outcome);
}

#[test]
fn classifies_all_site_errors_and_never_masks_unknown_html_as_empty_list() {
    // 1. Login required
    let err =
        parse_gallery_list_html(ERROR_LOGIN_REQUIRED_HTML, 200, Some("text/html")).unwrap_err();
    assert_eq!(err.code, ErrorCode::AuthRequired);

    // 2. Empty body / image Sad Panda (ExHentai access denied)
    let sad_panda = parse_gallery_list_html("", 200, Some("image/gif")).unwrap_err();
    assert_eq!(sad_panda.code, ErrorCode::ExAccessDenied);

    // 3. Quota / 509 limit
    let quota =
        parse_gallery_list_html(ERROR_QUOTA_EXCEEDED_HTML, 200, Some("text/html")).unwrap_err();
    assert_eq!(quota.code, ErrorCode::QuotaExceeded);

    // 4. Captcha / Cloudflare challenge
    let captcha = parse_gallery_list_html(ERROR_CAPTCHA_HTML, 403, Some("text/html")).unwrap_err();
    assert_eq!(captcha.code, ErrorCode::CaptchaRequired);

    // 5. IP banned
    let ip_ban = parse_gallery_list_html(ERROR_IP_BANNED_HTML, 200, Some("text/html")).unwrap_err();
    assert_eq!(ip_ban.code, ErrorCode::IpBanned);

    // 6. Content warning
    let warn = parse_gallery_detail_html(
        ERROR_CONTENT_WARNING_HTML,
        200,
        Some("text/html"),
        100,
        "0123456789",
        SiteKind::Eh,
    )
    .unwrap_err();
    assert_eq!(warn.code, ErrorCode::ContentWarning);

    // 7. Gallery removed / copyright claim
    let removed = parse_gallery_detail_html(
        ERROR_GALLERY_REMOVED_HTML,
        404,
        Some("text/html"),
        100,
        "0123456789",
        SiteKind::Eh,
    )
    .unwrap_err();
    assert_eq!(removed.code, ErrorCode::GalleryUnavailable);

    // 8. Unknown HTML structure is rejected with PARSE_ERROR (never silently treated as empty list)
    let unknown_list =
        parse_gallery_list_html(UNKNOWN_STRUCTURE_HTML, 200, Some("text/html")).unwrap_err();
    assert_eq!(unknown_list.code, ErrorCode::ParseError);

    let unknown_comments =
        parse_gallery_comments_html(UNKNOWN_STRUCTURE_HTML, 200, Some("text/html")).unwrap_err();
    assert_eq!(unknown_comments.code, ErrorCode::ParseError);
}

#[test]
fn parses_and_validates_rating_api_responses() {
    // Valid rating JSON
    let ok_json = r#"{"rating_avg":4.72,"rating_usr":4.5,"rating_cnt":99,"rating_irc":"irb"}"#;
    let res = parse_rating_response_body(ok_json, 200, Some("application/json"))
        .expect("valid rating json should succeed");
    assert_eq!(res.rating_avg, 4.72);
    assert_eq!(res.rating_usr, 4.5);
    assert_eq!(res.rating_cnt, 99);

    // Upstream JSON error
    let err_json = r#"{"error":"Invalid apikey"}"#;
    let err = parse_rating_response_body(err_json, 200, Some("application/json")).unwrap_err();
    assert_eq!(err.code, ErrorCode::AuthRequired);

    // Missing required field
    let missing_field = r#"{"rating_avg":4.5,"rating_usr":4.0}"#;
    let err_missing =
        parse_rating_response_body(missing_field, 200, Some("application/json")).unwrap_err();
    assert_eq!(err_missing.code, ErrorCode::ParseError);

    // Malformed JSON
    let bad_json = r#"{"rating_avg":4.5, broken"#;
    let err_bad = parse_rating_response_body(bad_json, 200, Some("application/json")).unwrap_err();
    assert_eq!(err_bad.code, ErrorCode::ParseError);

    // Login HTML returned on API endpoint
    let err_html =
        parse_rating_response_body(ERROR_LOGIN_REQUIRED_HTML, 200, Some("text/html")).unwrap_err();
    assert_eq!(err_html.code, ErrorCode::AuthRequired);
}

#[test]
fn enforces_url_allowlist_and_cookie_domain_path_secure_and_cdn_isolation() {
    // Purpose-specific URL allowlist
    let eh_html = Url::parse("https://e-hentai.org/g/123/0123456789/").unwrap();
    let ex_html = Url::parse("https://exhentai.org/favorites.php").unwrap();
    let eh_api = Url::parse("https://api.e-hentai.org/api.php").unwrap();
    let hath_cdn = Url::parse("https://abc123.hath.network/h/1122/img.jpg").unwrap();
    let evil_url = Url::parse("https://evil.example.com/g/123/0123456789/").unwrap();
    let http_insecure = Url::parse("http://e-hentai.org/g/123/0123456789/").unwrap();

    #[cfg(not(feature = "test-http-origin"))]
    {
        assert!(validate_url_for_purpose(&eh_html, RequestPurpose::SiteHtml).is_ok());
        assert!(validate_url_for_purpose(&ex_html, RequestPurpose::SiteHtml).is_ok());
        assert!(validate_url_for_purpose(&eh_api, RequestPurpose::SiteApi).is_ok());
        assert!(validate_url_for_purpose(&hath_cdn, RequestPurpose::ImageAsset).is_ok());
        assert!(validate_url_for_purpose(&evil_url, RequestPurpose::SiteHtml).is_err());
        assert!(validate_url_for_purpose(&http_insecure, RequestPurpose::SiteHtml).is_err());
        assert!(validate_url_for_purpose(&hath_cdn, RequestPurpose::SiteHtml).is_err());
    }
    #[cfg(feature = "test-http-origin")]
    {
        assert!(validate_url_for_purpose(&eh_html, RequestPurpose::SiteHtml, None).is_ok());
        assert!(validate_url_for_purpose(&ex_html, RequestPurpose::SiteHtml, None).is_ok());
        assert!(validate_url_for_purpose(&eh_api, RequestPurpose::SiteApi, None).is_ok());
        assert!(validate_url_for_purpose(&hath_cdn, RequestPurpose::ImageAsset, None).is_ok());
        assert!(validate_url_for_purpose(&evil_url, RequestPurpose::SiteHtml, None).is_err());
        assert!(validate_url_for_purpose(&http_insecure, RequestPurpose::SiteHtml, None).is_err());
        assert!(validate_url_for_purpose(&hath_cdn, RequestPurpose::SiteHtml, None).is_err());
    }

    // Cookie scoping: domain, path, secure, and CDN non-attachment
    let mut jar = CookieJar::new();
    let status = jar
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "998877".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "secret_hash_val".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "igneous".to_string(),
                value: "ex_secret_igneous".to_string(),
                domain: "exhentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: true,
                expiration_date: None,
            },
            StoredCookie {
                name: "sk".to_string(),
                value: "scoped_sk_val".to_string(),
                domain: "exhentai.org".to_string(),
                path: "/g".to_string(),
                secure: true,
                host_only: true,
                expiration_date: None,
            },
        ])
        .expect("valid cookies should be accepted");

    assert!(status.authenticated);
    assert!(status.has_ex_access);
    // Session status snapshot must never expose secret cookie values
    let status_json = serde_json::to_string(&status).unwrap();
    assert!(!status_json.contains("998877"));
    assert!(!status_json.contains("secret_hash_val"));
    assert!(!status_json.contains("ex_secret_igneous"));
    assert!(!status_json.contains("scoped_sk_val"));
    assert_eq!(redact_sensitive(&status_json), status_json);

    #[cfg(not(feature = "test-http-origin"))]
    {
        // Sent to e-hentai.org and subdomain api.e-hentai.org over HTTPS
        let eh_cookie = jar
            .cookie_header_for_url(&eh_html, RequestPurpose::SiteHtml)
            .expect("should attach EH cookies");
        assert!(eh_cookie.contains("ipb_member_id=998877"));
        assert!(!eh_cookie.contains("ex_secret_igneous"));

        let api_cookie = jar
            .cookie_header_for_url(&eh_api, RequestPurpose::SiteApi)
            .expect("should attach EH cookies to api.e-hentai.org");
        assert!(api_cookie.contains("ipb_pass_hash=secret_hash_val"));

        // Path-scoped cookie on exhentai.org: `sk` attached on /g/..., NOT attached on /favorites.php
        let ex_g_url = Url::parse("https://exhentai.org/g/123/0123456789/").unwrap();
        let ex_g_cookie = jar
            .cookie_header_for_url(&ex_g_url, RequestPurpose::SiteHtml)
            .expect("should attach igneous and sk on /g/");
        assert!(ex_g_cookie.contains("igneous=ex_secret_igneous"));
        assert!(ex_g_cookie.contains("sk=scoped_sk_val"));

        let ex_fav_cookie = jar
            .cookie_header_for_url(&ex_html, RequestPurpose::SiteHtml)
            .expect("should attach root igneous on /favorites.php");
        assert!(ex_fav_cookie.contains("igneous=ex_secret_igneous"));
        assert!(!ex_fav_cookie.contains("sk=scoped_sk_val"));

        // NEVER attached over plain HTTP when secure=true
        assert!(jar
            .cookie_header_for_url(&http_insecure, RequestPurpose::SiteHtml)
            .is_none());

        // NEVER attached to CDN / ImageAsset requests even if host is e-hentai.org or hath.network
        assert!(jar
            .cookie_header_for_url(&hath_cdn, RequestPurpose::ImageAsset)
            .is_none());
        assert!(jar
            .cookie_header_for_url(&eh_html, RequestPurpose::ImageAsset)
            .is_none());
    }
}

#[test]
fn cookie_jar_normalizes_identity_respects_max_age_and_expires_and_prevents_false_authenticated() {
    let eh_root = Url::parse("https://e-hentai.org/g/3000101/a1b2c3d4e5/").unwrap();

    // 1. Regression: `Set-Cookie: ipb_pass_hash=deleted; Domain=.e-hentai.org; Path=/; Max-Age=0`
    // must match normalized domain `e-hentai.org` and `Path=/`, removing `ipb_pass_hash` and
    // flipping `status().authenticated` to `false`.
    let mut jar = CookieJar::new();
    let initial = jar
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "valid_pass_hash_123".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();
    assert!(initial.authenticated);

    #[cfg(not(feature = "test-http-origin"))]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=deleted; Domain=.e-hentai.org; Path=/; Max-Age=0"],
    );
    #[cfg(feature = "test-http-origin")]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=deleted; Domain=.e-hentai.org; Path=/; Max-Age=0"],
        None,
    );

    let after_delete = jar.status();
    assert!(
        !after_delete.authenticated,
        "session.status must not remain authenticated after ipb_pass_hash is deleted"
    );
    assert!(!after_delete
        .cookie_names
        .contains(&"ipb_pass_hash".to_string()));

    // 2. Non-empty value with `Max-Age=0` or negative `Max-Age=-10` still deletes the cookie
    // (deletion is NOT limited to empty/"deleted" values).
    let _ = jar.set_cookies(vec![
        StoredCookie {
            name: "ipb_member_id".to_string(),
            value: "777001".to_string(),
            domain: ".e-hentai.org".to_string(),
            path: "/".to_string(),
            secure: true,
            host_only: false,
            expiration_date: None,
        },
        StoredCookie {
            name: "ipb_pass_hash".to_string(),
            value: "valid_pass_hash_123".to_string(),
            domain: "e-hentai.org".to_string(),
            path: "/".to_string(),
            secure: true,
            host_only: false,
            expiration_date: None,
        },
    ]);
    assert!(jar.status().authenticated);

    #[cfg(not(feature = "test-http-origin"))]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=non_empty_value_but_expired; Domain=.e-hentai.org; Path=/; Max-Age=0; Expires=Wed, 21 Oct 2099 07:28:00 GMT"],
    );
    #[cfg(feature = "test-http-origin")]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=non_empty_value_but_expired; Domain=.e-hentai.org; Path=/; Max-Age=0; Expires=Wed, 21 Oct 2099 07:28:00 GMT"],
        None,
    );
    assert!(
        !jar.status().authenticated,
        "Max-Age=0 must take precedence over future Expires and delete the cookie even with non-empty value"
    );

    // 3. Positive `Max-Age=3600` takes precedence over a past `Expires` date (RFC 6265 §5.3)
    #[cfg(not(feature = "test-http-origin"))]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=reissued_hash_456; Domain=.e-hentai.org; Path=/; Max-Age=3600; Expires=Thu, 01 Jan 1970 00:00:01 GMT"],
    );
    #[cfg(feature = "test-http-origin")]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=reissued_hash_456; Domain=.e-hentai.org; Path=/; Max-Age=3600; Expires=Thu, 01 Jan 1970 00:00:01 GMT"],
        None,
    );
    assert!(
        jar.status().authenticated,
        "Positive Max-Age must take precedence over past Expires"
    );

    // 4. Past `Expires` (without `Max-Age`) deletes the cookie
    #[cfg(not(feature = "test-http-origin"))]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=reissued_hash_456; Domain=.e-hentai.org; Path=/; Expires=Wed, 21 Oct 2015 07:28:00 GMT"],
    );
    #[cfg(feature = "test-http-origin")]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=reissued_hash_456; Domain=.e-hentai.org; Path=/; Expires=Wed, 21 Oct 2015 07:28:00 GMT"],
        None,
    );
    assert!(
        !jar.status().authenticated,
        "Past Expires without Max-Age must delete the cookie"
    );

    // 5. Path-specific identity: deleting a cookie on `Path=/g` must NOT delete the root `Path=/` cookie,
    // and setting auth cookies only on `Path=/g` or across mismatched domains must NOT report `authenticated: true`.
    let _ = jar.set_cookies(vec![
        StoredCookie {
            name: "ipb_member_id".to_string(),
            value: "777001".to_string(),
            domain: ".e-hentai.org".to_string(),
            path: "/".to_string(),
            secure: true,
            host_only: false,
            expiration_date: None,
        },
        StoredCookie {
            name: "ipb_pass_hash".to_string(),
            value: "root_pass_hash".to_string(),
            domain: ".e-hentai.org".to_string(),
            path: "/".to_string(),
            secure: true,
            host_only: false,
            expiration_date: None,
        },
    ]);
    assert!(jar.status().authenticated);

    // Attempt to delete ipb_pass_hash on Path=/g -> root Path=/ cookie remains intact
    #[cfg(not(feature = "test-http-origin"))]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=deleted; Domain=.e-hentai.org; Path=/g; Max-Age=0"],
    );
    #[cfg(feature = "test-http-origin")]
    jar.update_from_response_headers(
        &eh_root,
        ["ipb_pass_hash=deleted; Domain=.e-hentai.org; Path=/g; Max-Age=0"],
        None,
    );
    assert!(
        jar.status().authenticated,
        "Deleting Path=/g cookie must not delete Path=/ cookie"
    );

    // Setting ipb_pass_hash only on a subpath `/g` or on mismatched domains (`e-hentai.org` + `exhentai.org`)
    // must NOT report `authenticated: true`.
    let subpath_status = jar
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "subpath_only_hash".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/g".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();
    assert!(
        !subpath_status.authenticated,
        "Auth cookies restricted to subpath /g must not report global session authenticated"
    );

    let split_domain_status = jar
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: "e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "ex_only_hash".to_string(),
                domain: "exhentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();
    assert!(
        !split_domain_status.authenticated,
        "Split member_id on EH and pass_hash on EX must not report authenticated"
    );
}

#[test]
fn stored_cookie_expiration_date_filters_expired_cookies_and_accepts_future_or_session_cookies() {
    let mut jar = CookieJar::new();
    // Already-expired `ipb_pass_hash` (`expiration_date: Some(1_000_000)`) must be ignored/deleted
    let expired_status = jar
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: Some(4_102_444_800), // year 2100
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "expired_pass_hash".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: Some(1_000_000), // expired in 1970
            },
        ])
        .unwrap();
    assert!(
        !expired_status.authenticated,
        "Expired ipb_pass_hash must not authenticate session"
    );
    assert!(!expired_status
        .cookie_names
        .contains(&"ipb_pass_hash".to_string()));

    // Future `expiration_date` + session cookie (`expiration_date: None`) authenticate cleanly
    let valid_status = jar
        .set_cookies(vec![
            StoredCookie {
                name: "ipb_member_id".to_string(),
                value: "777001".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: Some(4_102_444_800),
            },
            StoredCookie {
                name: "ipb_pass_hash".to_string(),
                value: "valid_pass_hash".to_string(),
                domain: ".e-hentai.org".to_string(),
                path: "/".to_string(),
                secure: true,
                host_only: false,
                expiration_date: None,
            },
        ])
        .unwrap();
    assert!(valid_status.authenticated);
    assert_eq!(jar.cookies_snapshot().len(), 2);
}

#[test]
fn eh_cookie_rotation_and_deletion_preserve_ex_identities_in_full_snapshot_restore() {
    let eh = Url::parse("https://e-hentai.org/").unwrap();
    for expiration_date in [None, Some(4_102_444_800)] {
        let mut jar = CookieJar::new();
        let mut cookies = Vec::new();
        for domain in ["e-hentai.org", "exhentai.org"] {
            for (name, value) in [("ipb_member_id", "100"), ("ipb_pass_hash", "SYNTH_HASH")] {
                cookies.push(StoredCookie {
                    name: name.into(),
                    value: value.into(),
                    domain: domain.into(),
                    path: "/".into(),
                    secure: true,
                    host_only: false,
                    expiration_date,
                });
            }
        }
        cookies.push(StoredCookie {
            name: "igneous".into(),
            value: "SYNTH_EX".into(),
            domain: "exhentai.org".into(),
            path: "/".into(),
            secure: true,
            host_only: false,
            expiration_date,
        });
        jar.set_cookies(cookies).unwrap();
        let headers = ["sk=SYNTH_SK; Domain=.e-hentai.org; Path=/; Secure"];
        #[cfg(not(feature = "test-http-origin"))]
        jar.update_from_response_headers(&eh, headers);
        #[cfg(feature = "test-http-origin")]
        jar.update_from_response_headers(&eh, headers, None);
        let mut restored = CookieJar::new();
        let serialized = serde_json::to_string(&jar.cookies_snapshot()).unwrap();
        let status = restored
            .set_cookies(serde_json::from_str(&serialized).unwrap())
            .unwrap();
        assert!(status.authenticated && status.has_ex_access);
        assert_eq!(restored.cookies_snapshot().len(), 6);
        let headers = ["ipb_pass_hash=deleted; Domain=.e-hentai.org; Path=/; Max-Age=0"];
        #[cfg(not(feature = "test-http-origin"))]
        jar.update_from_response_headers(&eh, headers);
        #[cfg(feature = "test-http-origin")]
        jar.update_from_response_headers(&eh, headers, None);
        let snapshot = jar.cookies_snapshot();
        let ex: Vec<_> = snapshot
            .iter()
            .filter(|c| c.domain == "exhentai.org")
            .collect();
        assert_eq!(ex.len(), 3);
        assert!(ex.iter().all(|c| c.expiration_date == expiration_date));
        assert!(!snapshot
            .iter()
            .any(|c| c.domain == "e-hentai.org" && c.name == "ipb_pass_hash"));
        assert!(snapshot
            .iter()
            .any(|c| c.domain == "e-hentai.org" && c.name == "sk"));
        let serialized = serde_json::to_string(&snapshot).unwrap();
        let mut restored = CookieJar::new();
        let status = restored
            .set_cookies(serde_json::from_str(&serialized).unwrap())
            .unwrap();
        // A partial EH pair still blocks global auth; EX cookie identities remain intact.
        assert!(!status.authenticated);
        assert_eq!(restored.cookies_snapshot().len(), 5);
    }
}

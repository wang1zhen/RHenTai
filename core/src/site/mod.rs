pub mod client;
pub mod error;
pub mod parser;
pub mod policy;

pub use client::{
    parse_proxy, CommentListRequest, CommentPostRequest, FavoritesListRequest,
    FavoritesRemoveRequest, FavoritesSetRequest, GalleryDetailRequest, GalleryListRequest,
    GalleryPageRequest, InternalSessionCookiesUpdatedEvent, ListSource, Proxy, RatingSubmitRequest,
    Release, SessionSetCookiesRequest, SiteClient, SiteClientConfig, TopPeriod,
    DEFAULT_MAX_API_BYTES, DEFAULT_MAX_HTML_BYTES, DEFAULT_MAX_REDIRECT_HOPS,
    DEFAULT_MIN_HTML_INTERVAL, DEFAULT_READ_MAX_RETRIES,
};
pub use error::{classify_upstream_html, SiteError};
pub use parser::{
    extract_detail_script_vars, extract_user_comment_snapshot_html,
    inspect_favorites_post_response_for_rejection, parse_favorite_popup_form_html,
    parse_favorites_page_html, parse_gallery_comments_html, parse_gallery_detail_html,
    parse_gallery_list_html, parse_image_page_html, parse_rating_response_body,
    parse_star_style_rating, validate_comment_post_response_html,
    verify_favorite_popup_state_matches, FavoriteCategoryInfo, FavoritePopupState, FavoritesPage,
    GalleryComment, GalleryDetail, GalleryImagePage, GalleryListItem, GalleryListPage,
    GalleryThumbnail, GalleryVersion, ParsedGalleryDetailWithContext, RatingSubmitResult,
    UserCommentSnapshot, UserCommentSnapshotEntry,
};
pub use policy::{
    is_allowed_auth_cookie_domain, is_allowed_image_host, is_auth_cookie_target_host,
    validate_url_for_purpose, CookieJar, RequestPurpose, SessionStatusSnapshot, SiteKind,
    StoredCookie, ALLOWED_SESSION_COOKIE_NAMES,
};

/// Parses the certificate of a local HTTPS fixture.
#[cfg(feature = "test-http-origin")]
pub fn fixture_certificate(pem: &[u8]) -> Result<reqwest::Certificate, reqwest::Error> {
    reqwest::Certificate::from_pem(pem)
}

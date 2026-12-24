use crate::i18n::tr;
use rhentai_core::{ErrorCode, site::SiteError};

/// An error as shown to the user: what happened in Chinese, plus the stable code for reports.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub code: Option<ErrorCode>,
    pub message: String,
}

pub type Outcome<T> = Result<T, Failure>;

impl Failure {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }
}

impl From<SiteError> for Failure {
    fn from(error: SiteError) -> Self {
        let mut message = describe(error.code)
            .or_else(|| describe_library(&error.message))
            .map(str::to_owned)
            .unwrap_or_else(|| error.message.clone());
        if error.uncertain_outcome && error.code != ErrorCode::WriteUncertain {
            message.push_str(tr(
                " 操作可能已在站点生效，请先刷新确认，不要直接重复提交。",
            ));
        }
        Self {
            code: Some(error.code),
            message,
        }
    }
}

fn describe(code: ErrorCode) -> Option<&'static str> {
    Some(match code {
        ErrorCode::AuthRequired => tr("需要登录，或登录已失效。请到「账号与设置」重新登录。"),
        ErrorCode::ExAccessDenied => {
            tr("ExHentai 拒绝了访问：此账号可能没有 EX 权限，或权限尚未生效。")
        }
        ErrorCode::QuotaExceeded => tr("图片浏览额度已用完（509），请稍后再试。"),
        ErrorCode::CaptchaRequired => tr("站点要求人机验证，请先在浏览器中完成后再试。"),
        ErrorCode::IpBanned => tr("当前 IP 被站点临时限制，请停止操作并等待解除。"),
        ErrorCode::ContentWarning => tr("此画廊需要先在站点上确认内容警告。"),
        ErrorCode::GalleryUnavailable => tr("画廊不存在、已删除或因版权下架。"),
        ErrorCode::RateLimited => tr("请求过于频繁，请稍后再试。"),
        ErrorCode::ParseError => tr("无法识别站点返回的页面，站点可能已改版。"),
        ErrorCode::NetworkError => tr("网络连接失败，请检查网络或代理。"),
        ErrorCode::RequestTimeout => tr("请求超时，请检查网络后重试。"),
        ErrorCode::ResponseTooLarge => tr("内容超过大小限制，已停止读取。"),
        ErrorCode::ForbiddenUrl | ErrorCode::ForbiddenRedirect => {
            tr("站点指向了不受信任的地址，已阻止访问。")
        }
        ErrorCode::CommentRejected => tr("评论被拒绝：至少需要 10 个字符，且不能违反站点规则。"),
        ErrorCode::WriteUncertain => {
            tr("无法确认操作是否生效。请先刷新页面核对，不要直接重复提交。")
        }
        ErrorCode::IoError => tr("读写磁盘失败，请检查剩余空间和目录权限。"),
        ErrorCode::DatabaseError => tr("书库数据库出错，已停止写入。请检查磁盘后重启应用。"),
        ErrorCode::UnsupportedImage => tr("不支持此图片格式。"),
        _ => return None,
    })
}

/// The core's refusals that a user can run into; the others point to a defect.
fn describe_library(message: &str) -> Option<&'static str> {
    Some(match message {
        "Gallery is already local or still being removed" => {
            tr("这个画廊已在书库中、正在下载，或正在删除。")
        }
        "Download queue is full (200 tasks)" => tr("下载队列已满（200 个任务）。"),
        "A book supports at most 100 local tags" => tr("每本书最多 100 个本地标签。"),
        "Books cannot be exported into the library" => tr("不能导出到书库目录内，请选择其他目录。"),
        "Download is still running or stopping" => tr("下载还在停止，请稍后再试。"),
        "Local page failed its integrity check"
        | "Local page is missing or its length changed"
        | "Local page length changed while reading" => {
            tr("本地页面缺失或已损坏，请删除后重新下载。")
        }
        "Gallery changed since the download started" | "Gallery changed during scan" => {
            tr("画廊在下载期间有变动，请取消后重新下载。")
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncertain_writes_always_warn_against_repeating() {
        let timeout = Failure::from(SiteError::uncertain(ErrorCode::RequestTimeout, "x"));
        assert!(timeout.message.contains("不要直接重复提交"));
        let plain = Failure::from(SiteError::new(ErrorCode::RequestTimeout, "x"));
        assert!(!plain.message.contains("重复提交"));
        let library = Failure::from(SiteError::new(ErrorCode::LibraryError, "detail"));
        assert_eq!(library.message, "detail");
    }
}

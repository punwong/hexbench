//! Minimal WebDAV client for syncing `config.json`.
//!
//! Only the three verbs the app needs: PROPFIND (connectivity check), GET and
//! PUT, with HTTP Basic auth. Keeping it this small avoids pulling a whole
//! HTTP stack into a 1.5 MB installer.

use base64::Engine;
use std::time::Duration;

pub struct WebDav {
    base: String,
    user: String,
    pass: String,
}

impl WebDav {
    pub fn new(base: &str, user: &str, pass: &str) -> Self {
        let mut base = base.trim().to_string();
        if !base.ends_with('/') {
            base.push('/');
        }
        Self {
            base,
            user: user.to_string(),
            pass: pass.to_string(),
        }
    }

    fn agent(&self) -> ureq::Agent {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(8))
            .timeout_read(Duration::from_secs(20))
            .timeout_write(Duration::from_secs(20))
            .build()
    }

    fn auth(&self) -> String {
        let raw = format!("{}:{}", self.user, self.pass);
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(raw)
        )
    }

    fn url(&self, name: &str) -> String {
        format!("{}{}", self.base, name)
    }

    /// Check that the URL is a WebDAV collection we can talk to.
    pub fn test(&self) -> Result<(), String> {
        let url = self.base.clone();
        match self
            .agent()
            .request("PROPFIND", &url)
            .set("Authorization", &self.auth())
            .set("Depth", "0")
            .call()
        {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(401, _)) => Err("认证失败，请检查用户名和密码。".to_string()),
            Err(ureq::Error::Status(404, _)) => {
                Err("找不到远程目录，请检查 WebDAV 地址。".to_string())
            }
            Err(ureq::Error::Status(405, _)) => {
                Err("服务器不支持 WebDAV（PROPFIND 405），确认这是 WebDAV 地址".to_string())
            }
            Err(error) => Err(describe(error)),
        }
    }

    /// Fetch the remote file; `None` when it does not exist yet.
    pub fn get(&self, name: &str) -> Result<Option<String>, String> {
        let url = self.url(name);
        match self
            .agent()
            .get(&url)
            .set("Authorization", &self.auth())
            .call()
        {
            Ok(response) => response
                .into_string()
                .map(Some)
                .map_err(|error| error.to_string()),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(error) => Err(describe(error)),
        }
    }

    /// Upload the file.
    pub fn put(&self, name: &str, body: &str) -> Result<(), String> {
        let url = self.url(name);
        match self
            .agent()
            .put(&url)
            .set("Authorization", &self.auth())
            .set("Content-Type", "application/json; charset=utf-8")
            .send_string(body)
        {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(409, _)) | Err(ureq::Error::Status(404, _)) => {
                Err("远程目录不存在，请先在网盘中创建对应文件夹。".to_string())
            }
            Err(error) => Err(describe(error)),
        }
    }
}

/// Encrypt a password for storage in the config file (base64 of a DPAPI blob).
pub fn seal_secret(password: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(cipher) = crate::dpapi::protect(password) {
            return base64::engine::general_purpose::STANDARD.encode(cipher);
        }
    }
    String::new()
}

/// Decrypt a value produced by [`seal_secret`].
pub fn open_secret(sealed: &str) -> Option<String> {
    if sealed.is_empty() {
        return Some(String::new());
    }
    #[cfg(windows)]
    {
        let cipher = base64::engine::general_purpose::STANDARD
            .decode(sealed)
            .ok()?;
        crate::dpapi::unprotect(&cipher)
    }
    #[cfg(not(windows))]
    {
        let _ = sealed;
        None
    }
}

// Transport's Display may include the full URL (including query parameters).
// Return a short explanation and a separate, non-sensitive diagnostic line.
fn describe(error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(code, _) => {
            let message = match code {
                401 => "认证失败，请检查用户名和密码。",
                403 => "没有访问权限，请检查账户对该目录的权限。",
                500..=599 => "服务器暂时无法处理请求，请稍后重试。",
                _ => "服务器拒绝了请求，请检查 WebDAV 地址和账户权限。",
            };
            format!("{message}\nHTTP {code}")
        }
        ureq::Error::Transport(transport) => {
            let kind = transport.kind();
            let mut source = std::error::Error::source(&transport);
            let mut code = None;
            while let Some(cause) = source {
                if let Some(io) = cause.downcast_ref::<std::io::Error>() {
                    code = io.raw_os_error();
                    break;
                }
                source = cause.source();
            }
            let message = match code {
                Some(10061) => "服务器拒绝连接，请检查端口和 WebDAV 服务是否已启动。",
                Some(10060) => "连接超时，请检查网络后重试。",
                _ => match kind {
                    ureq::ErrorKind::InvalidUrl => "地址无效，请填写完整的 WebDAV 目录地址。",
                    ureq::ErrorKind::Dns => "找不到服务器，请检查域名和网络连接。",
                    _ => "无法连接到服务器，请检查 WebDAV 地址和网络连接。",
                },
            };
            match code {
                Some(code) => format!("{message}\n{kind:?} · 系统错误 {code}"),
                None => format!("{message}\n{kind:?}"),
            }
        }
    }
}

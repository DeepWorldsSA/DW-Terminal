//! Outgoing mail: the control codes. SMTP settings come from the environment, never from the repository.
use lettre::message::Mailbox;
use lettre::message::header::ContentType;
use lettre::{Message, SmtpTransport, Transport};

pub trait Mailer: Send + Sync {
    /// Blocking: call it on the blocking pool.
    fn send(&self, to: &str, subject: &str, body: &str) -> Result<(), String>;
}

pub struct Smtp {
    transport: SmtpTransport,
    from: Mailbox,
}

impl Smtp {
    /// `DW_SYNC_SMTP` (`smtps://user:pass@host:465` or `smtp://user:pass@host:587?tls=required`) and
    /// `DW_SYNC_MAIL_FROM`. None when `DW_SYNC_SMTP` is not set: the server runs without mail.
    pub fn from_env() -> Result<Option<Self>, String> {
        let Ok(url) = std::env::var("DW_SYNC_SMTP") else {
            return Ok(None);
        };
        let from = std::env::var("DW_SYNC_MAIL_FROM").map_err(|_| "DW_SYNC_MAIL_FROM is required with DW_SYNC_SMTP".to_string())?;
        let from = from.parse().map_err(|e| format!("DW_SYNC_MAIL_FROM: {e}"))?;
        let transport = SmtpTransport::from_url(&url).map_err(|e| format!("DW_SYNC_SMTP: {e}"))?.build();
        Ok(Some(Self { transport, from }))
    }
}

impl Mailer for Smtp {
    fn send(&self, to: &str, subject: &str, body: &str) -> Result<(), String> {
        let msg = Message::builder()
            .from(self.from.clone())
            .to(to.parse().map_err(|e| format!("recipient: {e}"))?)
            .subject(subject)
            .header(ContentType::TEXT_PLAIN)
            .body(body.to_string())
            .map_err(|e| e.to_string())?;
        self.transport.send(&msg).map(|_| ()).map_err(|e| e.to_string())
    }
}

/// Plausible address: one '@', no space nor control character. The SMTP server checks the rest.
pub fn valid_address(s: &str) -> bool {
    let s = s.trim();
    let mut parts = s.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && s.len() <= 254 && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

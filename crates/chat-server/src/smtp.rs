//! An SMTP mail provider for the `email` backend: send through a plain SMTP
//! server (Gmail included) with `lettre`, STARTTLS on 587 or implicit TLS on
//! 465. Settings come from the environment; the password lives in a file so
//! it never appears in logs or error text.

use std::fmt;
use std::path::PathBuf;

use async_trait::async_trait;
use lettre::message::{Mailbox as LetterMailbox, Message, MessageBuilder, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};

use email::{Email, EmailError, EmailId, EmailProvider, Mailbox};

/// Settings read once at start: host, port, user, and the password from the
/// file `CHAT_SMTP_PASSWORD_FILE` names.
pub struct SmtpProvider {
    host: String,
    port: u16,
    user: String,
    password: String,
}

impl fmt::Debug for SmtpProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpProvider")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &"[redacted]")
            .finish()
    }
}

impl SmtpProvider {
    /// `CHAT_SMTP_HOST` (default `smtp.gmail.com`), `CHAT_SMTP_PORT` (default
    /// 587, STARTTLS; 465 means implicit TLS), `CHAT_SMTP_USER` (required),
    /// `CHAT_SMTP_PASSWORD_FILE` (required). Errors name the missing variable
    /// and never contain the password or the file's contents.
    pub fn from_env() -> Result<Self, String> {
        let host = std::env::var("CHAT_SMTP_HOST").unwrap_or_else(|_| "smtp.gmail.com".into());
        let port = match std::env::var("CHAT_SMTP_PORT") {
            Ok(s) => s.parse().map_err(|_| "CHAT_SMTP_PORT is not a number".to_string())?,
            Err(_) => 587,
        };
        let user = env_required("CHAT_SMTP_USER")?;
        let file = env_required("CHAT_SMTP_PASSWORD_FILE")?;
        let password = std::fs::read_to_string(PathBuf::from(&file))
            .map_err(|e| format!("CHAT_SMTP_PASSWORD_FILE ({file}) could not be read: {e}"))?
            .trim_end()
            .to_string();
        if password.is_empty() {
            return Err("CHAT_SMTP_PASSWORD_FILE is empty".to_string());
        }
        Ok(Self { host, port, user, password })
    }
}

/// Build the lettre message from an `email::Email`: a multipart alternative
/// of the text and html parts (only one if only one is present), the from
/// falling back to `default_from`, display names kept including non-ASCII.
/// Pure, so it is testable without a server.
pub fn message_of(email: &Email, default_from: &Mailbox) -> Result<Message, String> {
    if email.to.is_empty() {
        return Err("no recipient (`to` is empty)".to_string());
    }
    if email.html.is_none() && email.text.is_none() {
        return Err("no body part (neither html nor text)".to_string());
    }
    let from = email.from.as_ref().unwrap_or(default_from);

    let mut builder = MessageBuilder::new()
        .from(letter_mailbox(from)?)
        .subject(email.subject.clone());
    for to in &email.to {
        builder = builder.to(letter_mailbox(to)?);
    }
    for cc in &email.cc {
        builder = builder.cc(letter_mailbox(cc)?);
    }
    if email.html.is_some() && email.text.is_some() {
        let part = MultiPart::alternative()
            .singlepart(SinglePart::plain(email.text.clone().unwrap()))
            .singlepart(SinglePart::html(email.html.clone().unwrap()));
        return builder.multipart(part).map_err(|e| e.to_string());
    }
    let part = match &email.html {
        Some(html) => SinglePart::html(html.clone()),
        None => SinglePart::plain(email.text.clone().unwrap()),
    };
    builder.singlepart(part).map_err(|e| e.to_string())
}

fn env_required(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("{name} is not set"))
}

fn letter_mailbox(m: &Mailbox) -> Result<LetterMailbox, String> {
    let address: Address = m
        .address
        .parse()
        .map_err(|e| format!("invalid address `{}`: {e}", m.address))?;
    Ok(LetterMailbox::new(m.name.clone(), address))
}

#[async_trait]
impl EmailProvider for SmtpProvider {
    async fn send(&self, email: &Email) -> Result<EmailId, EmailError> {
        // `email::send` resolves `from` from `default_from` before dispatch, so
        // the message already carries its sender; pass it as the fallback.
        let from = email
            .from
            .as_ref()
            .ok_or_else(|| EmailError::Invalid("SMTP send without a sender".into()))?;
        let message = message_of(email, from).map_err(EmailError::Invalid)?;

        let creds = Credentials::new(self.user.clone(), self.password.clone());
        let tls = TlsParameters::builder(self.host.clone())
            .build()
            .map_err(EmailError::provider)?;
        let transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&self.host)
            .credentials(creds)
            .port(self.port)
            // 465 is implicit TLS (connect wrapped in TLS); anything else STARTTLS.
            .tls(if self.port == 465 { Tls::Wrapper(tls) } else { Tls::Required(tls) })
            .build();

        // lettre's SMTP response carries no message id, so the server's
        // confirmation line (e.g. "250 2.0.0 Ok: queued as …") stands in.
        transport
            .send(message)
            .await
            .map(|r| EmailId(r.first_line().unwrap_or_default().to_string()))
            .map_err(|e| EmailError::Provider(format!("SMTP send failed: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email() -> Email {
        Email::to("someone@example.com")
            .from(("Idea Chat", "no-reply@example.com"))
            .subject("Your code")
            .html("<p>hi</p>")
            .text("hi")
    }

    #[test]
    fn message_of_text_and_html_is_multipart_alternative() {
        let default = Mailbox::new("no-reply@example.com");
        let raw = String::from_utf8(message_of(&email(), &default).unwrap().formatted()).unwrap();
        assert!(raw.contains("multipart/alternative"), "got: {raw}");
        assert!(raw.contains("text/plain"), "got: {raw}");
        assert!(raw.contains("text/html"), "got: {raw}");
    }

    #[test]
    fn message_of_text_only() {
        let default = Mailbox::new("no-reply@example.com");
        let e = Email::to("someone@example.com")
            .from("no-reply@example.com")
            .subject("Your code")
            .text("hi");
        let raw = String::from_utf8(message_of(&e, &default).unwrap().formatted()).unwrap();
        assert!(raw.contains("text/plain"), "got: {raw}");
        assert!(!raw.contains("text/html"), "got: {raw}");
    }

    #[test]
    fn message_of_html_only() {
        let default = Mailbox::new("no-reply@example.com");
        let e = Email::to("someone@example.com")
            .from("no-reply@example.com")
            .subject("Your code")
            .html("<p>hi</p>");
        let raw = String::from_utf8(message_of(&e, &default).unwrap().formatted()).unwrap();
        assert!(raw.contains("text/html"), "got: {raw}");
        assert!(!raw.contains("text/plain"), "got: {raw}");
    }

    #[test]
    fn message_of_keeps_non_ascii_display_names() {
        let default = Mailbox::new("no-reply@example.com");
        let e = Email::to(("Zoë", "zoe@example.com"))
            .from(("Idea Chat", "no-reply@example.com"))
            .subject("Votre code")
            .text("bonjour");
        let msg = message_of(&e, &default).unwrap();
        assert!(msg.headers().get_raw("To").unwrap().contains("Zoë"));
        assert!(msg.headers().get_raw("From").unwrap().contains("Idea Chat"));
    }

    #[test]
    fn message_of_missing_from_uses_default() {
        let default = Mailbox::named("Idea Chat", "no-reply@example.com");
        let e = Email::to("someone@example.com").subject("code").text("hi");
        let msg = message_of(&e, &default).unwrap();
        assert!(msg.headers().get_raw("From").unwrap().contains("no-reply@example.com"));
    }

    #[test]
    fn message_of_no_recipient_errors() {
        let default = Mailbox::new("no-reply@example.com");
        let e = Email::builder().subject("code").text("hi");
        assert_eq!(message_of(&e, &default).unwrap_err(), "no recipient (`to` is empty)");
    }

    #[test]
    fn from_env_refuses_missing_settings_and_keeps_file_contents_out_of_the_error() {
        let secret = "super-secret-app-password";
        let dir = std::env::temp_dir().join("smtp-secret-test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pw"), format!("{secret}\n")).unwrap();

        // No user: refuse, and the error must not contain the file's contents.
        std::env::remove_var("CHAT_SMTP_USER");
        std::env::set_var("CHAT_SMTP_PASSWORD_FILE", dir.join("pw"));
        let err = SmtpProvider::from_env().unwrap_err();
        assert!(err.contains("CHAT_SMTP_USER"), "got: {err}");
        assert!(!err.contains(secret), "got: {err}");

        // No password file: refuse naming the variable.
        std::env::set_var("CHAT_SMTP_USER", "me@gmail.com");
        std::env::remove_var("CHAT_SMTP_PASSWORD_FILE");
        let err = SmtpProvider::from_env().unwrap_err();
        assert!(err.contains("CHAT_SMTP_PASSWORD_FILE"), "got: {err}");

        // Both set: the password is read and trimmed, host/port defaulted.
        std::env::set_var("CHAT_SMTP_PASSWORD_FILE", dir.join("pw"));
        let p = SmtpProvider::from_env().unwrap();
        assert_eq!(p.host, "smtp.gmail.com");
        assert_eq!(p.port, 587);
        assert_eq!(p.user, "me@gmail.com");
        assert_eq!(p.password, secret);
    }
}

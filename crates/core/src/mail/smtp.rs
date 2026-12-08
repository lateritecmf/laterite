//! The `smtp` driver, over lettre with a pooled connection and rustls.

use async_trait::async_trait;
use lettre::message::header::{ContentType, Header, HeaderName, HeaderValue};
use lettre::message::{Attachment as LettreAttachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message as LettreMessage, Tokio1Executor};

use super::{Address, Envelope, Mailer};
use crate::config::SmtpConfig;
use crate::error::{CoreError, CoreResult};

/// Sends through an SMTP server.
pub struct SmtpMailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    host: String,
    port: u16,
}

/// How a connection to an SMTP server is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Security {
    /// TLS from the first byte: port 465.
    Implicit,
    /// A plain greeting, then STARTTLS, required: port 587.
    StartTls,
    /// No encryption: a local catcher.
    None,
}

/// The security `encryption` asks for on `port` of `host`.
///
/// `auto` (and blank) goes by the port: TLS from the start on 465, none for a
/// catcher on this machine, STARTTLS anywhere else. A named mode is kept,
/// except where the port cannot speak it: 587 greets in plain text and 465
/// never does, so `tls` on 587 is STARTTLS and `starttls` on 465 is TLS from
/// the start. `ssl` and `smtps` read as `tls`.
fn security(encryption: &str, port: u16, host: &str) -> CoreResult<Security> {
    let local = matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]");
    Ok(match encryption.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => match port {
            465 => Security::Implicit,
            587 => Security::StartTls,
            _ if local => Security::None,
            _ => Security::StartTls,
        },
        "tls" | "ssl" | "smtps" => match port {
            587 => Security::StartTls,
            _ => Security::Implicit,
        },
        "starttls" => match port {
            465 => Security::Implicit,
            _ => Security::StartTls,
        },
        "none" => Security::None,
        other => {
            return Err(CoreError::Config(format!(
                "mail.smtp.encryption `{other}` is not one of auto, starttls, tls, none"
            )))
        }
    })
}

/// What went wrong with a send, in words that say what to change.
fn explain(error: &lettre::transport::smtp::Error, host: &str, port: u16) -> String {
    let said = error.to_string();
    let lower = said.to_lowercase();
    if lower.contains("invalidcontenttype") || lower.contains("corrupt message") {
        return format!(
            "{host} did not answer with TLS on port {port}. Port 587 starts in plain text (STARTTLS); port 465 is TLS from the start. Set the encryption to Automatic, or match it to the port"
        );
    }
    if error.is_timeout() {
        return format!("{host} did not answer on port {port} in time. Check the host, the port, and that the server allows this machine");
    }
    if lower.contains("connection refused") {
        return format!("{host} refused the connection on port {port}. Check the port");
    }
    if lower.contains("dns") || lower.contains("failed to lookup") || lower.contains("resolve") {
        return format!("the host {host} could not be found. Check its spelling");
    }
    if lower.contains("certificate") {
        return format!("{host}'s certificate was not accepted: {said}");
    }
    if error.is_permanent() && (lower.contains("535") || lower.contains("auth")) {
        return format!("{host} refused the username or password: {said}");
    }
    if lower.contains("starttls") {
        return format!("{host} does not offer STARTTLS on port {port}: {said}");
    }
    said
}

impl SmtpMailer {
    /// A transport for `config`; `encryption` is `auto`, `starttls`, `tls`
    /// or `none`.
    pub fn from_config(config: &SmtpConfig) -> CoreResult<Self> {
        let host = config.host.trim();
        if host.is_empty() {
            return Err(CoreError::Config("mail.smtp.host is empty".to_string()));
        }
        let builder = match security(&config.encryption, config.port, host)? {
            Security::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host),
            Security::Implicit => AsyncSmtpTransport::<Tokio1Executor>::relay(host),
            Security::None => Ok(AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(
                host,
            )),
        }
        .map_err(|e| CoreError::Config(format!("mail.smtp: {e}")))?;
        let mut builder = builder
            .port(config.port)
            .timeout(Some(std::time::Duration::from_secs(
                config.timeout_seconds.max(1),
            )));
        if !config.username.is_empty() {
            builder = builder.credentials(Credentials::new(
                config.username.clone(),
                config.password.clone(),
            ));
        }
        Ok(Self {
            transport: builder.build(),
            host: host.to_string(),
            port: config.port,
        })
    }
}

fn mailbox(address: &Address) -> CoreResult<Mailbox> {
    address
        .to_string()
        .parse::<Mailbox>()
        .map_err(|e| CoreError::Validation(format!("address `{address}`: {e}")))
}

/// One envelope as a message lettre can hand to a transport.
/// The `X-Priority` header: `1` (highest) to `5` (lowest).
#[derive(Clone)]
struct XPriority(String);

impl Header for XPriority {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str("X-Priority")
    }
    fn parse(s: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self(s.to_string()))
    }
    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), self.0.clone())
    }
}

pub(super) fn build_message(envelope: &Envelope) -> CoreResult<LettreMessage> {
    let mut builder = LettreMessage::builder()
        .from(mailbox(&envelope.from)?)
        .subject(envelope.subject.clone());
    for to in &envelope.to {
        builder = builder.to(mailbox(to)?);
    }
    for cc in &envelope.cc {
        builder = builder.cc(mailbox(cc)?);
    }
    for bcc in &envelope.bcc {
        builder = builder.bcc(mailbox(bcc)?);
    }
    if let Some(reply_to) = &envelope.reply_to {
        builder = builder.reply_to(mailbox(reply_to)?);
    }
    if let Some(sender) = &envelope.sender {
        builder = builder.sender(mailbox(sender)?);
    }
    if let Some(level) = envelope.priority {
        builder = builder.header(XPriority(level.to_string()));
    }
    let text = SinglePart::builder()
        .header(ContentType::TEXT_PLAIN)
        .body(envelope.text.clone());
    let body = match &envelope.html {
        Some(html) => MultiPart::alternative().singlepart(text).singlepart(
            SinglePart::builder()
                .header(ContentType::TEXT_HTML)
                .body(html.clone()),
        ),
        None => MultiPart::mixed().singlepart(text),
    };
    let typed = |file: &super::Attachment| {
        ContentType::parse(&file.content_type)
            .unwrap_or(ContentType::parse("application/octet-stream").expect("a valid type"))
    };
    // Pictures the body shows travel beside it; files hang off the whole.
    let files = &envelope.attachments;
    let mut body = body;
    if !envelope.inline.is_empty() {
        body = MultiPart::related().multipart(body);
        for image in &envelope.inline {
            body = body.singlepart(
                LettreAttachment::new_inline(image.cid.clone())
                    .body(image.file.bytes.clone(), typed(&image.file)),
            );
        }
    }
    let mut mixed = if files.is_empty() {
        body
    } else {
        MultiPart::mixed().multipart(body)
    };
    for file in files {
        mixed = mixed.singlepart(
            LettreAttachment::new(file.filename.clone()).body(file.bytes.clone(), typed(file)),
        );
    }
    builder
        .multipart(mixed)
        .map_err(|e| CoreError::Internal(format!("mail could not be built: {e}")))
}

#[async_trait]
impl Mailer for SmtpMailer {
    fn name(&self) -> &'static str {
        "smtp"
    }

    async fn deliver(&self, envelope: &Envelope) -> CoreResult<()> {
        let message = build_message(envelope)?;
        self.transport.send(message).await.map(|_| ()).map_err(|e| {
            CoreError::Internal(format!("smtp: {}", explain(&e, &self.host, self.port)))
        })
    }
}

#[cfg(test)]
mod security_tests {
    use super::{security, Security};

    #[test]
    fn automatic_goes_by_the_port() {
        assert_eq!(
            security("auto", 465, "smtp.acme.com").unwrap(),
            Security::Implicit
        );
        assert_eq!(
            security("", 587, "smtp.acme.com").unwrap(),
            Security::StartTls
        );
        assert_eq!(
            security("auto", 2525, "smtp.acme.com").unwrap(),
            Security::StartTls
        );
        assert_eq!(security("auto", 1025, "localhost").unwrap(), Security::None);
        assert_eq!(
            security("auto", 587, "localhost").unwrap(),
            Security::StartTls
        );
    }

    #[test]
    fn a_mode_the_port_cannot_speak_is_read_as_the_one_it_can() {
        // What most mail screens call TLS on 587 is STARTTLS.
        assert_eq!(
            security("tls", 587, "smtp.acme.com").unwrap(),
            Security::StartTls
        );
        assert_eq!(
            security("ssl", 465, "smtp.acme.com").unwrap(),
            Security::Implicit
        );
        assert_eq!(
            security("starttls", 465, "smtp.acme.com").unwrap(),
            Security::Implicit
        );
        assert_eq!(
            security("starttls", 25, "smtp.acme.com").unwrap(),
            Security::StartTls
        );
        assert_eq!(
            security("none", 587, "smtp.acme.com").unwrap(),
            Security::None
        );
        assert!(security("tsl", 587, "smtp.acme.com").is_err());
    }
}

/// Hands each message to the local `sendmail` program.
pub struct SendmailMailer {
    command: String,
}

impl SendmailMailer {
    /// A mailer running `command`, or `sendmail` from the path when empty.
    pub fn new(command: &str) -> Self {
        let command = command.trim();
        Self {
            command: if command.is_empty() {
                "sendmail".to_string()
            } else {
                command.to_string()
            },
        }
    }
}

#[async_trait]
impl Mailer for SendmailMailer {
    fn name(&self) -> &'static str {
        "sendmail"
    }

    /// Runs the program with `-t -i` and writes the message to it: the
    /// recipients are read from the headers, and a line holding one dot does
    /// not end the message.
    async fn deliver(&self, envelope: &Envelope) -> CoreResult<()> {
        use tokio::io::AsyncWriteExt;
        let message = build_message(envelope)?;
        let failed = |e: std::io::Error| CoreError::Internal(format!("sendmail: {e}"));
        let mut child = tokio::process::Command::new(&self.command)
            .arg("-t")
            .arg("-i")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(failed)?;
        if let Some(mut stdin) = child.stdin.take() {
            // A program that stops reading early is judged by how it exits.
            let written = async {
                stdin.write_all(&message.formatted()).await?;
                stdin.shutdown().await
            }
            .await;
            match written {
                Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => return Err(failed(e)),
                _ => {}
            }
        }
        let output = child.wait_with_output().await.map_err(failed)?;
        if output.status.success() {
            Ok(())
        } else {
            Err(CoreError::Internal(format!(
                "sendmail exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope() -> Envelope {
        Envelope {
            from: Address::parse("Acme <no-reply@acme.com>").unwrap(),
            to: vec![Address::parse("ada@acme.com").unwrap()],
            cc: Vec::new(),
            bcc: Vec::new(),
            reply_to: None,
            subject: "Hello".to_string(),
            text: "A line.\n.\nAnother.".to_string(),
            html: None,
            attachments: Vec::new(),
            sender: None,
            priority: None,
            inline: Vec::new(),
        }
    }

    #[test]
    fn the_built_message_carries_the_sender_the_priority_and_inline_pictures() {
        let mut envelope = envelope();
        envelope.html = Some("<p><img src=\"cid:logo\"></p>".to_string());
        envelope.sender = crate::mail::Address::parse("Mailer <bounces@acme.example>");
        envelope.priority = Some(1);
        let message = crate::mail::Message::raw("x", "y", None)
            .embed("logo", "logo.png", "image/png", vec![1, 2, 3])
            .attach("terms.pdf", "application/pdf", vec![4, 5, 6]);
        envelope.attachments = message.attachments;
        envelope.inline = message.inline;
        let built =
            String::from_utf8_lossy(&build_message(&envelope).unwrap().formatted()).to_string();
        assert!(built.contains("Sender: "), "{built}");
        assert!(built.contains("bounces@acme.example"));
        assert!(built.contains("X-Priority: 1"), "{built}");
        assert!(built.contains("multipart/related"), "{built}");
        assert!(built.contains("Content-ID: <logo>"), "{built}");
        assert!(built.contains("Content-Disposition: inline"), "{built}");
        assert!(built.contains("filename=\"terms.pdf\""), "{built}");
        // The picture sits with the body, the file after both.
        assert!(built.find("multipart/related").unwrap() < built.find("terms.pdf").unwrap());
    }

    #[tokio::test]
    async fn sendmail_pipes_the_message_and_reports_a_failing_program() {
        // `true` stands in for the program: it takes the message and succeeds.
        assert!(SendmailMailer::new("true")
            .deliver(&envelope())
            .await
            .is_ok());
        // A program that exits non-zero is a failed delivery, to be retried.
        let refused = SendmailMailer::new("false").deliver(&envelope()).await;
        assert!(refused.unwrap_err().to_string().contains("sendmail exited"));
        // So is one that is not there.
        assert!(SendmailMailer::new("/nonexistent/sendmail")
            .deliver(&envelope())
            .await
            .is_err());
    }
}

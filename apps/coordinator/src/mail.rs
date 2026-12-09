//! Mail für Preisanfragen: Versand (SMTP), Abruf der Antworten (IMAP, Postfach von
//! `GALA_MAIL_FROM`) und Zerlegen eingegangener Mails. Zugangsdaten stehen in den URLs aus der
//! Umgebung und werden nie geloggt.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use lettre::message::header::ContentType;
use lettre::message::{Attachment as MailAttachment, Mailbox, MultiPart, SinglePart};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::state::AppState;

pub const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const NET_TIMEOUT: Duration = Duration::from_secs(30);
/// Mails je Abruf; der Rest kommt beim nächsten.
const MAX_PER_POLL: usize = 50;
/// Längste Wartezeit auf einen Befehl an den Mailserver (Suche, Abruf einer Mail, Markieren).
const CMD_TIMEOUT: Duration = Duration::from_secs(300);
/// Größere Mails (Anhänge) werden nicht übernommen.
const MAX_MAIL_BYTES: usize = 25 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Attachment {
    pub name: String,
    pub data: Vec<u8>,
}

pub struct OutMail<'a> {
    pub to: &'a str,
    pub subject: &'a str,
    pub body: &'a str,
    pub attachment: Option<Attachment>,
}

/// Ist der Versand eingerichtet?
pub fn smtp_ready(cfg: &Config) -> bool {
    cfg.smtp_url.is_some() && cfg.mail_from.is_some()
}

pub const SMTP_MISSING: &str =
    "Mailversand ist auf dem Server nicht eingerichtet (GALA_SMTP_URL, GALA_MAIL_FROM)";

/// Verschickt eine Mail von `GALA_MAIL_FROM`; Antworten landen damit im IMAP-Postfach.
pub async fn send(cfg: &Config, m: OutMail<'_>) -> Result<(), String> {
    let (Some(url), Some(from)) = (&cfg.smtp_url, &cfg.mail_from) else {
        return Err(SMTP_MISSING.into());
    };
    let from: Mailbox = from
        .parse()
        .map_err(|_| "GALA_MAIL_FROM ist keine gültige Adresse".to_string())?;
    let to: Mailbox =
        m.to.parse()
            .map_err(|_| format!("„{}“ ist keine gültige E-Mail-Adresse", m.to))?;
    let builder = Message::builder().from(from).to(to).subject(m.subject);
    let text = SinglePart::plain(m.body.to_string());
    let message = match m.attachment {
        Some(a) => {
            let mime = ContentType::parse(XLSX_MIME).map_err(|e| e.to_string())?;
            builder.multipart(
                MultiPart::mixed()
                    .singlepart(text)
                    .singlepart(MailAttachment::new(a.name).body(a.data, mime)),
            )
        }
        None => builder.singlepart(text),
    }
    .map_err(|e| format!("Mail nicht erzeugbar: {e}"))?;
    let transport = AsyncSmtpTransport::<Tokio1Executor>::from_url(url)
        .map_err(|e| format!("GALA_SMTP_URL ungültig: {e}"))?
        .timeout(Some(NET_TIMEOUT))
        .build();
    transport
        .send(message)
        .await
        .map_err(|e| format!("Versand fehlgeschlagen: {e}"))?;
    Ok(())
}

// --- Eingehende Mails ----------------------------------------------------------------------

/// Eine zerlegte Mail.
#[derive(Debug, Clone)]
pub struct MailParts {
    /// Message-ID; fehlt sie, der SHA-256 der Mail.
    pub message_id: String,
    pub from: String,
    pub subject: String,
    pub date: Option<DateTime<Utc>>,
    pub body: String,
    pub attachments: Vec<Attachment>,
    /// Automatische Antwort: Abwesenheitsnotiz oder Unzustellbarkeitsbericht.
    pub auto: bool,
}

/// RFC 3834 (`Auto-Submitted`), übliche Kennungen von Abwesenheitsnotizen und
/// Unzustellbarkeitsberichte (`multipart/report`).
fn is_auto_reply(msg: &mail_parser::Message<'_>) -> bool {
    let h = msg.headers();
    let text = |name: &str| {
        h.value(name)
            .and_then(|v| v.as_text())
            .map(|t| t.trim().to_ascii_lowercase())
    };
    text("Auto-Submitted").is_some_and(|v| v.split(';').next().is_some_and(|t| t.trim() != "no"))
        || h.contains("X-Autoreply")
        || h.contains("X-Autorespond")
        || text("Precedence").as_deref() == Some("auto_reply")
        || msg.is_content_type("multipart", "report")
}

pub fn parse_mail(raw: &[u8]) -> Option<MailParts> {
    let msg = mail_parser::MessageParser::default().parse(raw)?;
    let message_id = msg.message_id().map_or_else(
        || format!("sha256:{}", hex::encode(Sha256::digest(raw))),
        |id| format!("<{}>", id.trim_matches(['<', '>'])),
    );
    let from = msg
        .from()
        .and_then(|f| f.first())
        .and_then(|m| m.address().map(str::to_string))
        .unwrap_or_default();
    let attachments = msg
        .attachments()
        .filter_map(|p| {
            let name = p.attachment_name()?.to_string();
            Some(Attachment {
                name,
                data: p.decoded().into_owned(),
            })
        })
        .collect();
    Some(MailParts {
        message_id,
        from,
        subject: msg.subject().unwrap_or_default().to_string(),
        date: msg
            .date()
            .and_then(|d| DateTime::from_timestamp(d.to_timestamp(), 0)),
        body: msg.body_text(0).map(|b| b.into_owned()).unwrap_or_default(),
        attachments,
        auto: is_auto_reply(&msg),
    })
}

/// Erste Anfragenummer (`ANF-JJJJ-NNNN`, Groß-/Kleinschreibung egal) im Text, normalisiert.
pub fn find_inquiry_nr(text: &str) -> Option<String> {
    let b = text.as_bytes();
    (0..b.len()).find_map(|i| {
        let rest = &b[i..];
        if rest.len() < 13 || !rest[..4].eq_ignore_ascii_case(b"ANF-") {
            return None;
        }
        let year = &rest[4..8];
        let digits = rest[9..].iter().take_while(|c| c.is_ascii_digit()).count();
        let before_ok = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        (before_ok && year.iter().all(u8::is_ascii_digit) && rest[8] == b'-' && digits >= 4).then(
            || {
                format!(
                    "ANF-{}-{}",
                    String::from_utf8_lossy(year),
                    String::from_utf8_lossy(&rest[9..9 + digits])
                )
            },
        )
    })
}

/// Zugang zum Postfach aus `GALA_IMAP_URL`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImapTarget {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub pass: String,
    pub mailbox: String,
}

fn percent_decode(s: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3).ok_or("unvollständige %-Kodierung")?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| "ungültige %-Kodierung")?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "kein UTF-8".into())
}

/// `imaps://benutzer:passwort@host[:port][/postfach]` (Port 993) oder `imap://…` (Port 143,
/// unverschlüsselt). Sonderzeichen in Benutzer und Passwort %-kodiert.
pub fn parse_imap_url(url: &str) -> Result<ImapTarget, String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("imaps://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("imap://") {
        (false, r)
    } else {
        return Err("GALA_IMAP_URL muss mit imaps:// oder imap:// beginnen".into());
    };
    let (auth, rest) = rest
        .rsplit_once('@')
        .ok_or("GALA_IMAP_URL ohne Benutzer und Passwort")?;
    let (user, pass) = auth.split_once(':').ok_or("GALA_IMAP_URL ohne Passwort")?;
    let (hostport, mailbox) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = if let Some(r) = hostport.strip_prefix('[') {
        let (h, p) = r.split_once(']').ok_or("GALA_IMAP_URL: Host ungültig")?;
        (h, p.strip_prefix(':'))
    } else {
        hostport
            .split_once(':')
            .map_or((hostport, None), |(h, p)| (h, Some(p)))
    };
    let port = match port {
        Some(p) => p.parse().map_err(|_| "GALA_IMAP_URL: Port ungültig")?,
        None if tls => 993,
        None => 143,
    };
    if host.is_empty() || user.is_empty() {
        return Err("GALA_IMAP_URL: Host oder Benutzer fehlt".into());
    }
    let mailbox = percent_decode(mailbox.trim_end_matches('/'))?;
    Ok(ImapTarget {
        tls,
        host: host.to_string(),
        port,
        user: percent_decode(user)?,
        pass: percent_decode(pass)?,
        mailbox: if mailbox.is_empty() {
            "INBOX".into()
        } else {
            mailbox
        },
    })
}

trait ImapStream: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug> ImapStream for T {}

type Session = async_imap::Session<Box<dyn ImapStream>>;

fn tls_config() -> Result<rustls::ClientConfig, String> {
    let mut roots = rustls::RootCertStore::empty();
    let certs = rustls_native_certs::load_native_certs();
    for c in certs.certs {
        let _ = roots.add(c);
    }
    if roots.is_empty() {
        return Err("keine Stammzertifikate gefunden".into());
    }
    // ring ausdrücklich: im Abhängigkeitsbaum sind zwei Krypto-Anbieter aktiv.
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())
        .map(|b| b.with_root_certificates(roots).with_no_client_auth())
}

/// Sitzung und UIDVALIDITY des Postfachs (UIDs gelten nur zusammen damit).
async fn connect(t: &ImapTarget) -> Result<(Session, u32), String> {
    let tcp = tokio::time::timeout(
        NET_TIMEOUT,
        tokio::net::TcpStream::connect((t.host.as_str(), t.port)),
    )
    .await
    .map_err(|_| "Zeitüberschreitung beim Verbinden".to_string())?
    .map_err(|e| format!("Verbindung fehlgeschlagen: {e}"))?;
    let stream: Box<dyn ImapStream> = if t.tls {
        let connector = tokio_rustls::TlsConnector::from(Arc::new(tls_config()?));
        let name = rustls::pki_types::ServerName::try_from(t.host.clone())
            .map_err(|_| "Hostname ungültig".to_string())?;
        Box::new(
            connector
                .connect(name, tcp)
                .await
                .map_err(|e| format!("TLS fehlgeschlagen: {e}"))?,
        )
    } else {
        Box::new(tcp)
    };
    let mut client = async_imap::Client::new(stream);
    client
        .read_response()
        .await
        .map_err(|e| format!("Keine Begrüßung vom Server: {e}"))?
        .ok_or("Server hat die Verbindung geschlossen")?;
    let mut session = client
        .login(&t.user, &t.pass)
        .await
        .map_err(|(e, _)| format!("Anmeldung fehlgeschlagen: {e}"))?;
    let mailbox = session
        .select(&t.mailbox)
        .await
        .map_err(|e| format!("Postfach {} nicht wählbar: {e}", t.mailbox))?;
    Ok((session, mailbox.uid_validity.unwrap_or(0)))
}

/// Je Mail eine Datei `imap-inflight-<uidvalidity>-<uid>` mit der Zahl der Versuche, solange sie
/// gespeichert wird: Bricht ihr Auslesen den Prozess ab (PDFium, präparierter Anhang), käme sie
/// sonst nach jedem Neustart wieder.
const INFLIGHT_PREFIX: &str = "imap-inflight-";
/// Nach so vielen abgebrochenen Versuchen wird eine Mail ohne Speichern als gelesen markiert.
const MAX_TRIES: u32 = 2;

/// Bisherige Versuche laut Zustandsdatei (fehlt oder unlesbar: keine).
fn tries_of(content: Option<&str>) -> u32 {
    content.and_then(|c| c.trim().parse().ok()).unwrap_or(0)
}

/// Wartet höchstens [`CMD_TIMEOUT`] auf den Mailserver: Eine still abgebrochene Verbindung
/// darf den Abruf nicht für immer anhalten.
async fn within<T>(
    what: &str,
    fut: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(CMD_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| Err(format!("Zeitüberschreitung beim {what}")))
}

/// Ruft ungelesene Mails mit Anfragenummer im Betreff ab. Gespeicherte Antworten werden als
/// gelesen markiert; Mails ohne passende Anfrage bleiben ungelesen (für einen Menschen) und
/// werden bis zum Neustart nicht erneut geladen (`skip`: UIDVALIDITY und UID).
async fn poll_once(
    state: &AppState,
    t: &ImapTarget,
    skip: &mut HashSet<(u32, u32)>,
) -> Result<(usize, usize), String> {
    let (mut session, validity) = tokio::time::timeout(Duration::from_secs(60), connect(t))
        .await
        .map_err(|_| "Zeitüberschreitung bei der Anmeldung".to_string())??;
    let mut uids: Vec<u32> = within("Suchen", async {
        session
            .uid_search("UNSEEN SUBJECT \"ANF-\"")
            .await
            .map_err(|e| format!("Suche fehlgeschlagen: {e}"))
    })
    .await?
    .into_iter()
    .collect();
    uids.retain(|uid| !skip.contains(&(validity, *uid)));
    // Neueste zuerst: Übersprungene Mails dürfen neue nicht verdrängen.
    uids.sort_unstable_by(|a, b| b.cmp(a));
    let (mut stored, mut skipped) = (0, 0);
    for uid in uids.into_iter().take(MAX_PER_POLL) {
        let raw = within("Abruf", async {
            let mut fetches = session
                .uid_fetch(uid.to_string(), "BODY.PEEK[]")
                .await
                .map_err(|e| format!("Abruf fehlgeschlagen: {e}"))?;
            let mut raw = None;
            while let Some(f) = fetches.next().await {
                let f = f.map_err(|e| format!("Abruf fehlgeschlagen: {e}"))?;
                if let Some(body) = f.body() {
                    raw = Some(body.to_vec());
                }
            }
            Ok(raw)
        })
        .await?;
        let Some(raw) = raw.filter(|r| r.len() <= MAX_MAIL_BYTES) else {
            skip.insert((validity, uid));
            skipped += 1;
            continue;
        };
        let inflight = state
            .cfg
            .state_dir
            .join(format!("{INFLIGHT_PREFIX}{validity}-{uid}"));
        let tries = tries_of(std::fs::read_to_string(&inflight).ok().as_deref());
        if tries >= MAX_TRIES {
            flag_seen(&mut session, uid).await?;
            let _ = std::fs::remove_file(&inflight);
            tracing::error!(
                uid,
                "IMAP: Speichern dieser Mail brach wiederholt ab; als gelesen markiert, \
                 Antwort bitte von Hand hochladen"
            );
            skipped += 1;
            continue;
        }
        std::fs::write(&inflight, (tries + 1).to_string())
            .map_err(|e| format!("Zustandsdatei nicht schreibbar: {e}"))?;
        // Ohne Zeitgrenze: Ein abgebrochenes Speichern zählte sonst als Absturz.
        let saved = crate::inquiries::store_mail(state, &raw).await;
        let _ = std::fs::remove_file(&inflight);
        match saved {
            Ok(true) => {
                flag_seen(&mut session, uid).await?;
                stored += 1;
            }
            Ok(false) => {
                skip.insert((validity, uid));
                skipped += 1;
            }
            Err(e) => {
                tracing::warn!(uid, error = %e, "IMAP: Antwort nicht gespeichert");
                skipped += 1;
            }
        }
    }
    let _ = tokio::time::timeout(CMD_TIMEOUT, session.logout()).await;
    Ok((stored, skipped))
}

/// Markiert eine Mail als gelesen.
async fn flag_seen(session: &mut Session, uid: u32) -> Result<(), String> {
    within("Markieren", async {
        let res = session
            .uid_store(uid.to_string(), "+FLAGS (\\Seen)")
            .await
            .map_err(|e| format!("Markieren fehlgeschlagen: {e}"))?;
        tokio::pin!(res);
        while res.next().await.is_some() {}
        Ok(())
    })
    .await
}

/// Ruft das Postfach alle `GALA_IMAP_POLL_S` Sekunden ab, bis `stop`.
pub async fn run_imap(state: AppState, stop: CancellationToken) {
    let Some(url) = state.cfg.imap_url.clone() else {
        return;
    };
    let target = match parse_imap_url(&url) {
        Ok(t) => t,
        Err(e) => {
            tracing::error!(error = %e, "IMAP-Abruf abgeschaltet");
            return;
        }
    };
    tracing::info!(host = %target.host, mailbox = %target.mailbox, "IMAP-Abruf aktiv");
    let mut last_error: Option<String> = None;
    let mut skip = HashSet::new();
    loop {
        match poll_once(&state, &target, &mut skip).await {
            Ok((stored, skipped)) => {
                if stored > 0 || skipped > 0 {
                    tracing::info!(stored, skipped, "IMAP: Antworten abgerufen");
                }
                if last_error.take().is_some() {
                    tracing::info!("IMAP: Abruf geht wieder");
                }
            }
            // Derselbe Fehler nur einmal im Log.
            Err(e) if last_error.as_deref() != Some(e.as_str()) => {
                tracing::warn!(error = %e, "IMAP: Abruf fehlgeschlagen");
                last_error = Some(e);
            }
            Err(_) => {}
        }
        *state.imap_status.lock().unwrap_or_else(|p| p.into_inner()) =
            Some((Utc::now(), last_error.clone()));
        tokio::select! {
            () = stop.cancelled() => break,
            () = tokio::time::sleep(state.cfg.imap_poll) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inquiry_numbers_are_found() {
        assert_eq!(
            find_inquiry_nr("AW: Preisanfrage anf-2026-0012 – Grün GmbH").as_deref(),
            Some("ANF-2026-0012")
        );
        assert_eq!(
            find_inquiry_nr("Re: ANF-2026-12345").as_deref(),
            Some("ANF-2026-12345")
        );
        assert_eq!(find_inquiry_nr("ANF-2026-001"), None);
        assert_eq!(find_inquiry_nr("XANF-2026-0001"), None);
        assert_eq!(find_inquiry_nr("Preisanfrage"), None);
        assert_eq!(
            find_inquiry_nr("ANF-20x6-0001 ANF-2027-0002").as_deref(),
            Some("ANF-2027-0002")
        );
        assert_eq!(find_inquiry_nr("Ä ANF-"), None);
    }

    #[test]
    fn imap_urls() {
        let t =
            parse_imap_url("imaps://anfragen%40gala.de:p%3Ass@mail.gala.de/Lieferanten").unwrap();
        assert_eq!(
            t,
            ImapTarget {
                tls: true,
                host: "mail.gala.de".into(),
                port: 993,
                user: "anfragen@gala.de".into(),
                pass: "p:ss".into(),
                mailbox: "Lieferanten".into(),
            }
        );
        let t = parse_imap_url("imap://u:p@127.0.0.1:1143").unwrap();
        assert_eq!((t.tls, t.port, t.mailbox.as_str()), (false, 1143, "INBOX"));
        let t = parse_imap_url("imaps://u:p@[::1]:994/").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("::1", 994));
        assert_eq!(parse_imap_url("imaps://u:p@[::1]").unwrap().port, 993);
        assert!(parse_imap_url("pop3://u:p@x").is_err());
        assert!(parse_imap_url("imaps://x").is_err());
        assert!(parse_imap_url("imaps://u:p@x:abc").is_err());
    }

    #[test]
    fn mails_are_split() {
        let raw = b"From: Baustoff AG <verkauf@baustoff.de>\r\n\
Subject: AW: Preisanfrage ANF-2026-0003\r\n\
Date: Tue, 8 Dec 2026 10:00:00 +0100\r\n\
Message-ID: <abc@baustoff.de>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSchotter 0/32: 18,50 EUR/t\r\n\
--b\r\nContent-Type: text/csv; name=\"preise.csv\"\r\nContent-Disposition: attachment; filename=\"preise.csv\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nU3BsaXR0OzIyLDAw\r\n--b--\r\n";
        let m = parse_mail(raw).unwrap();
        assert_eq!(m.message_id, "<abc@baustoff.de>");
        assert_eq!(m.from, "verkauf@baustoff.de");
        assert_eq!(
            find_inquiry_nr(&m.subject).as_deref(),
            Some("ANF-2026-0003")
        );
        assert!(m.body.contains("18,50 EUR/t"));
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].name, "preise.csv");
        assert_eq!(m.attachments[0].data, b"Splitt;22,00");
        assert_eq!(m.date.unwrap().to_rfc3339(), "2026-12-08T09:00:00+00:00");
        let no_id = parse_mail(b"Subject: x\r\n\r\nHallo").unwrap();
        assert!(no_id.message_id.starts_with("sha256:"));
        assert!(!m.auto && !no_id.auto);
    }

    #[test]
    fn auto_replies_are_recognized() {
        let auto = |raw: &[u8]| parse_mail(raw).unwrap().auto;
        assert!(auto(
            b"Subject: Automatische Antwort: ANF-2026-0003\r\n\
              Auto-Submitted: auto-replied\r\n\r\nIch bin im Urlaub."
        ));
        assert!(!auto(b"Subject: x\r\nAuto-Submitted: no\r\n\r\nHallo"));
        assert!(auto(b"Subject: x\r\nX-Autoreply: yes\r\n\r\nHallo"));
        assert!(auto(b"Subject: x\r\nPrecedence: auto_reply\r\n\r\nHallo"));
        assert!(!auto(b"Subject: x\r\nPrecedence: bulk\r\n\r\nHallo"));
        assert!(auto(
            b"Subject: Unzustellbar: ANF-2026-0003\r\nMIME-Version: 1.0\r\n\
              Content-Type: multipart/report; report-type=delivery-status; boundary=\"r\"\r\n\r\n\
              --r\r\nContent-Type: text/plain\r\n\r\nNicht zustellbar.\r\n--r--\r\n"
        ));
    }

    #[test]
    fn inflight_tries_are_read_leniently() {
        assert_eq!(tries_of(Some("1\n")), 1);
        assert_eq!(tries_of(Some("2")), 2);
        assert_eq!(tries_of(Some("Müll")), 0);
        assert_eq!(tries_of(None), 0);
    }
}

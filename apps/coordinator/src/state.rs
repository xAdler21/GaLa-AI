//! Gemeinsamer Anwendungszustand.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use db::PgPool;
use tokio::sync::Notify;

use crate::auth::LoginLimiter;
use crate::chatbot::{ChatActivity, ChatLog, SharedChatbot};
use crate::config::Config;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub cfg: Arc<Config>,
    pub limiter: LoginLimiter,
    /// Dokumenten-Chatbot; `None`, wenn nicht aktiviert (siehe `chatbot::NOT_ENABLED`).
    pub chat: Option<SharedChatbot>,
    /// Letzte Chat-Anfragen für das Admin-Panel.
    pub chat_log: ChatLog,
    /// Laufende Chats (der EK-Scan pausiert währenddessen).
    pub chat_activity: ChatActivity,
    /// Kurzer Zeitlimit-Client für den LLM-Zustand im Admin-Panel.
    pub llm_status: Option<Arc<llm::LlmClient>>,
    /// Zuletzt gezählter Stand der Einkaufspreise (teure Zählung, siehe `index_status`).
    pub ek_stats: EkStatsCache,
    /// Weckt die Hintergrundarbeit (Materialbedarf, Antworten auslesen) nach neuen Aufträgen.
    pub work: Arc<Notify>,
    /// Letzter IMAP-Abruf und sein Fehler (Admin-Panel).
    pub imap_status: ImapStatus,
}

pub type ImapStatus = Arc<Mutex<Option<(DateTime<Utc>, Option<String>)>>>;

/// Zeitpunkt und Zählerstand der letzten EK-Zählung.
pub type EkStatsCache = Arc<Mutex<Option<(Instant, (i64, i64, i64))>>>;

impl AppState {
    #[cfg(test)]
    pub fn new(db: PgPool, cfg: Config) -> Self {
        Self::with_chat(db, cfg, None)
    }

    pub fn with_chat(db: PgPool, cfg: Config, chat: Option<SharedChatbot>) -> Self {
        let llm_status = llm::LlmClient::new(cfg.llm_url.clone(), Duration::from_secs(2))
            .ok()
            .map(Arc::new);
        Self {
            db,
            cfg: Arc::new(cfg),
            // In 10 Minuten: 5 Versuche je Nutzername + IP, 20 je IP
            limiter: LoginLimiter::new(5, 20, Duration::from_secs(600)),
            chat,
            chat_log: ChatLog::default(),
            chat_activity: ChatActivity::default(),
            llm_status,
            ek_stats: Arc::default(),
            work: Arc::default(),
            imap_status: Arc::default(),
        }
    }
}

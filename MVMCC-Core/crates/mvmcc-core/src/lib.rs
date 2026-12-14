pub use mvmcc_session::{
    barred_kick, check_version, clicked_line, connect_account, connect_account_as, connect_offline,
    connect_offline_as, connect_online, connect_online_as, offline_uuid, query_status, query_udp,
    read_capture, retryable_kick, server_version, set_capture, supported_versions, Backoff,
    BossBar, BossColor, CaptureConfig, CapturedFrame, ChatMode, ChatSender, ChatSource, Click,
    ClientSettings, Command, ErrorKind, Event, Handle, MainHand, Player, QueryInfo, ServerVersion,
    SessionError, Sidebar, SidebarLine, SkinParts, Span, StatusQuery, DUPLICATE_LOGIN_KEY,
    MAX_BODY, PROTOCOL, STABLE_AFTER,
};

#[cfg(feature = "fault-injection")]
pub use mvmcc_session::{
    chat_body, connect_offline_faulted, connect_online_faulted, faulted_packet_id, Fault,
};

pub use mvmcc_chat::{parse_lang, set_locale, spans_to_plain, LangTable};

/// The Minecraft version language files are fetched for: the newest one Core speaks.
pub fn language_version() -> &'static str {
    newest()
        .and_then(|p| p.versions.last().copied())
        .unwrap_or("")
}

/// Locales that version ships besides English, as `(code, display name)` sorted by
/// code. English is built in; these are downloaded only when a frontend picks one.
pub fn languages() -> &'static [(&'static str, &'static str)] {
    newest().map(|p| p.languages).unwrap_or(&[])
}

fn newest() -> Option<&'static mvmcc_data::Protocol> {
    mvmcc_data::PROTOCOLS
        .iter()
        .copied()
        .max()
        .and_then(mvmcc_data::protocol)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_are_baked_in_for_the_newest_version() {
        let newest = mvmcc_data::protocol(PROTOCOL).and_then(|p| p.versions.last());
        assert_eq!(Some(&language_version()), newest);
        let list = languages();
        assert!(list.len() > 100, "{} languages", list.len());
        assert!(list.windows(2).all(|w| w[0].0 < w[1].0), "not sorted");
        assert!(list.iter().any(|(code, _)| *code == "de_de"));
        assert!(!list.iter().any(|(code, _)| *code == "en_us"));
    }
}

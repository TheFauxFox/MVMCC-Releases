//! What the client tells the server about itself (`client_information`).

/// Who may send us chat. Vanilla's `ChatVisiblity`, by network id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatMode {
    /// Player chat and system messages.
    #[default]
    Full,
    /// System messages and command output only; no player chat.
    CommandsOnly,
    /// Nothing but game info; the server also refuses our chat.
    Hidden,
}

/// The hand the player model holds items in (`HumanoidArm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MainHand {
    Left,
    #[default]
    Right,
}

/// Displayed skin layers, as vanilla's `PlayerModelPart` bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkinParts(pub u8);

impl SkinParts {
    pub const CAPE: u8 = 0x01;
    pub const JACKET: u8 = 0x02;
    pub const LEFT_SLEEVE: u8 = 0x04;
    pub const RIGHT_SLEEVE: u8 = 0x08;
    pub const LEFT_PANTS: u8 = 0x10;
    pub const RIGHT_PANTS: u8 = 0x20;
    pub const HAT: u8 = 0x40;
    pub const ALL: SkinParts = SkinParts(0x7f);
}

impl Default for SkinParts {
    fn default() -> Self {
        Self::ALL
    }
}

/// Client options the server sees. Sent at login, again after every reconfiguration,
/// and at once when changed with `Handle::set_client_settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSettings {
    /// Minecraft locale code (`en_us`, `de_de`), at most 16 characters. Servers and
    /// plugins use it to pick the language of what they send.
    pub locale: String,
    pub chat_mode: ChatMode,
    /// Whether chat colours are shown (servers may strip them when off).
    pub chat_colors: bool,
    pub skin_parts: SkinParts,
    pub main_hand: MainHand,
    /// Whether the server may list us among the players in its status reply.
    pub allow_server_listing: bool,
}

impl Default for ClientSettings {
    fn default() -> Self {
        Self {
            locale: "en_us".into(),
            chat_mode: ChatMode::Full,
            chat_colors: true,
            skin_parts: SkinParts::ALL,
            main_hand: MainHand::Right,
            allow_server_listing: true,
        }
    }
}

/// The server reads the locale with `readUtf(16)`; longer kicks us.
const MAX_LOCALE: usize = 16;

impl ClientSettings {
    /// `Err` with the reason when the server would refuse these settings.
    pub fn check(&self) -> Result<(), String> {
        let ok = !self.locale.is_empty()
            && self.locale.chars().count() <= MAX_LOCALE
            && self
                .locale
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if ok {
            Ok(())
        } else {
            Err(format!(
                "locale {:?} must be 1 to {MAX_LOCALE} lowercase letters, digits or _",
                self.locale
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_the_server_would_refuse_are_caught() {
        let with = |locale: &str| ClientSettings {
            locale: locale.into(),
            ..ClientSettings::default()
        };
        assert!(with("en_us").check().is_ok());
        assert!(with("zh_hk").check().is_ok());
        assert!(with("").check().is_err());
        assert!(with("a_very_long_locale_x").check().is_err());
        assert!(with("en_US").check().is_err());
        assert!(with("en us").check().is_err());
    }
}

//! `client_information` as this family lays it out.

use mvmcc_common::{ChatMode, ClientSettings, MainHand, SkinParts};
use mvmcc_proto::Writer;

/// View distance we ask for. Core never reads chunks; the server sends what it likes.
const VIEW_DISTANCE: u8 = 8;

/// Body of `minecraft:client_information` (configuration and play share it).
pub(crate) fn client_information(settings: &ClientSettings, particles: bool) -> Vec<u8> {
    let mut out = Writer::new();
    out.string(&settings.locale);
    out.u8(VIEW_DISTANCE);
    out.varint(match settings.chat_mode {
        ChatMode::Full => 0,
        ChatMode::CommandsOnly => 1,
        ChatMode::Hidden => 2,
    });
    out.bool(settings.chat_colors);
    out.u8(settings.skin_parts.0 & SkinParts::ALL.0);
    out.varint(match settings.main_hand {
        MainHand::Left => 0,
        MainHand::Right => 1,
    });
    out.bool(false); // text filtering
    out.bool(settings.allow_server_listing);
    if particles {
        out.varint(0); // particles: all
    }
    out.into_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_encode_as_before() {
        // The bytes Core sent before settings were configurable.
        let mut old = Writer::new();
        old.string("en_us");
        old.u8(8);
        old.varint(0);
        old.bool(true);
        old.u8(0x7f);
        old.varint(1);
        old.bool(false);
        old.bool(true);
        old.varint(0);
        assert_eq!(
            client_information(&ClientSettings::default(), true),
            old.into_vec()
        );
    }

    #[test]
    fn fields_land_where_vanilla_reads_them() {
        let settings = ClientSettings {
            locale: "de_de".into(),
            chat_mode: ChatMode::Hidden,
            chat_colors: false,
            skin_parts: SkinParts(SkinParts::CAPE | SkinParts::HAT),
            main_hand: MainHand::Left,
            allow_server_listing: false,
        };
        let body = client_information(&settings, true);
        let mut r = mvmcc_proto::Reader::new(&body);
        assert_eq!(r.string(16).unwrap(), "de_de");
        assert_eq!(r.u8().unwrap(), 8);
        assert_eq!(r.varint().unwrap(), 2);
        assert!(!r.bool().unwrap());
        assert_eq!(r.u8().unwrap(), 0x41);
        assert_eq!(r.varint().unwrap(), 0);
        assert!(!r.bool().unwrap());
        assert!(!r.bool().unwrap());
        assert_eq!(r.varint().unwrap(), 0);
        assert_eq!(r.remaining(), 0);
    }
}

include!(concat!(env!("OUT_DIR"), "/protocol_data.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_777_is_26_3() {
        let p = protocol(777).expect("777");
        assert_eq!(p.versions, &["26.3"]);
        assert_eq!(p.java, 25);
        assert!(p.stable);
        assert_eq!(
            p.server_jar_sha1,
            "33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c"
        );
        // Newer releases are added by the update pipeline, so only the start is fixed.
        assert!(PROTOCOLS.starts_with(&[
            47, 107, 108, 109, 110, 210, 315, 316, 335, 338, 340, 393, 401, 404, 477, 480, 485,
            490, 498, 573, 575, 578, 735, 736, 751, 753, 754, 755, 756, 757, 758, 759, 760, 761,
            762, 763, 764, 765, 766, 767, 768, 769, 770, 771, 772, 773, 774, 775, 776, 777, 778
        ]));
        assert_eq!(Some(&NEWEST), PROTOCOLS.iter().max());
    }

    #[test]
    fn protocol_47_is_1_8() {
        let p = protocol(47).expect("47");
        assert_eq!(p.versions.first(), Some(&"1.8"));
        assert_eq!(p.versions.last(), Some(&"1.8.9"));
        let play = p.table(State::Play, Direction::Clientbound);
        assert_eq!(play.id("minecraft:chat"), Some(0x02));
        assert_eq!(play.id("minecraft:disconnect"), Some(0x40));
        assert_eq!(
            p.table(State::Play, Direction::Serverbound)
                .id("minecraft:resource_pack"),
            Some(0x19)
        );
    }

    #[test]
    fn capabilities_match_the_spec_table() {
        assert_eq!(min_protocol(Capability::ChatSigning), 759);
        assert_eq!(min_protocol(Capability::ProfileKeys), 759);
        assert_eq!(min_protocol(Capability::SigningRevision), 760);
        assert_eq!(min_protocol(Capability::MessageAcks), 761);
        assert_eq!(min_protocol(Capability::ConfigurationPhase), 764);
        assert_eq!(min_protocol(Capability::ChunkBatchAcks), 764);
        assert_eq!(min_protocol(Capability::Reconfiguration), 764);
        assert_eq!(min_protocol(Capability::NbtText), 765);
        assert_eq!(min_protocol(Capability::Transfer), 766);
        assert_eq!(min_protocol(Capability::Cookies), 766);
        assert!(has(777, Capability::Transfer));
        assert!(!has(758, Capability::ChatSigning));
        assert!(has(759, Capability::ChatSigning));
        assert!(!has(763, Capability::ConfigurationPhase));
    }

    #[test]
    fn ids_round_trip_for_every_packet() {
        let p = protocol(777).unwrap();
        for state in [
            State::Handshake,
            State::Status,
            State::Login,
            State::Configuration,
            State::Play,
        ] {
            for dir in [Direction::Clientbound, Direction::Serverbound] {
                let table = p.table(state, dir);
                for (id, name) in table.by_id.iter().copied().enumerate() {
                    if name.is_empty() {
                        assert_eq!(table.name(id as u32), None);
                        continue;
                    }
                    assert_eq!(table.name(id as u32), Some(name));
                    assert_eq!(table.id(name), Some(id as u32));
                }
            }
        }
    }

    #[test]
    fn argument_types_are_in_protocol_order() {
        let types = protocol(777).unwrap().argument_types;
        assert_eq!(types.len(), 62);
        assert_eq!(types[0], "brigadier:bool");
        assert_eq!(types[5], "brigadier:string");
        assert_eq!(types[20], "minecraft:message");
        assert_eq!(types[61], "minecraft:uuid");
    }

    #[test]
    fn known_configuration_ids() {
        let table = protocol(777)
            .unwrap()
            .table(State::Configuration, Direction::Clientbound);
        assert_eq!(table.id("minecraft:finish_configuration"), Some(3));
        assert_eq!(table.id("minecraft:cookie_request"), Some(0));
        assert_eq!(table.name(3), Some("minecraft:finish_configuration"));
    }
}

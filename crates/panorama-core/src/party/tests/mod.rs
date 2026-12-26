use super::*;
use crate::addons::Kind;

mod clock;
mod drift;
mod health;
mod host;
mod knock;
mod member;
mod protocol;
mod release;
mod resilience;
mod sequences;
mod share;
mod sound;
mod starts;

const SECRET: &str = "0123456789abcdef0123456789abcdef";

fn secret() -> transport::PartySecret {
    transport::PartySecret::from_hex(SECRET).unwrap()
}

fn sent_to(out: &[HostOutput], to: ConnId) -> Vec<Down> {
    out.iter()
        .filter_map(|output| match output {
            HostOutput::Send { conn, msg } if *conn == to => Some(msg.clone()),
            _ => None,
        })
        .collect()
}

/// The endpoint behind `conn`: another one for each.
fn remote(conn: ConnId) -> String {
    format!("endpoint-{}", conn.0)
}

fn media() -> PartyMedia {
    PartyMedia {
        film_id: "tt0111161".into(),
        kind: Kind::Movie,
        video_id: "tt0111161".into(),
        title: "The Film".into(),
        release: PartyRelease {
            cached: None,
            addon: "com.stremio.sourcebox.addon".into(),
            torrent: Some(TorrentRef {
                info_hash: "a".repeat(40),
                file_idx: Some(1),
            }),
            label: "Sourcebox\nThe.Film.1080p.WEB-DL".into(),
            binge_group: Some("sourcebox|1080p".into()),
            file_name: None,
            file_size: None,
        },
        shared: None,
    }
}

fn english_subtitles() -> TrackChoice {
    TrackChoice {
        audio: None,
        subtitle: Some(TrackKey {
            language: Some("en".into()),
            title: Some("English [SDH]".into()),
            codec: Some("subrip".into()),
            external: true,
            source: None,
        }),
    }
}

#[test]
fn the_secret_never_prints() {
    let host = HostSession::new("Alex".into(), secret(), HostSettings::default());
    let member = MemberSession::new("Sam".into(), secret());
    let hello = Up::Hello {
        name: "Sam".into(),
        version: PROTOCOL_VERSION,
        secret: secret(),
    };
    for printed in [
        format!("{host:?}"),
        format!("{member:?}"),
        format!("{hello:?}"),
    ] {
        assert!(!printed.contains(SECRET), "{printed}");
    }
}

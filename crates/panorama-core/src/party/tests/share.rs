use super::*;
use url::Url;

const SAM: ConnId = ConnId(1);
const ADDON: &str = "https://aio.example/stremio/config-abc/manifest.json";
const LINK: &str = "https://aio.example/api/v1/debrid/playback/secret-auth/-/file/tt1/Film.mkv";
const CDN: &str = "https://cdn.torbox.example/dl/token/Film.mkv";

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

/// A host and one friend, every message passing through its wire form.
struct Room {
    host: HostSession,
    member: MemberSession,
    got: Vec<MemberOutput>,
    sent: Vec<Down>,
    last_mint: u64,
    now: i64,
}

impl Room {
    fn new(settings: HostSettings, member: MemberSession, addons: &[&str]) -> Self {
        let mut room = Self::empty(settings, member, addons);
        room.join();
        room
    }

    fn empty(settings: HostSettings, member: MemberSession, addons: &[&str]) -> Self {
        let mut room = Self {
            host: HostSession::new("Alex".into(), secret(), settings),
            member,
            got: Vec::new(),
            sent: Vec::new(),
            last_mint: 0,
            now: 0,
        };
        room.member_gets(MemberInput::Addons(addons.iter().map(|a| url(a)).collect()));
        room
    }

    fn join(&mut self) {
        self.host_gets(HostInput::Connected {
            conn: SAM,
            remote: remote(SAM),
        });
        self.member_gets(MemberInput::Start);
    }

    fn host_gets(&mut self, input: HostInput) {
        self.now += 10;
        for output in self.host.handle(self.now, input) {
            match output {
                HostOutput::Send { conn: SAM, msg } => {
                    let msg = decode_down(&encode(&msg)).expect("a valid message");
                    self.sent.push(msg.clone());
                    self.member_gets(MemberInput::Down(msg));
                }
                HostOutput::Mint { conn: SAM, id, .. } => self.last_mint = id,
                _ => {}
            }
        }
    }

    fn member_gets(&mut self, input: MemberInput) {
        self.now += 10;
        for output in self.member.handle(self.now, input) {
            match output {
                MemberOutput::Send(msg) => {
                    let msg = decode_up(&encode(&msg)).expect("a valid message");
                    self.host_gets(HostInput::Message { conn: SAM, msg });
                }
                output => self.got.push(output),
            }
        }
    }

    fn play(&mut self, link: &str) {
        let link = HostLink::new(url(link), url(ADDON));
        self.host_gets(HostInput::SetMedia {
            media: media(),
            at: 0.0,
            link,
        });
    }

    /// The host's app found the file `link` redirects to.
    fn resolved(&mut self, link: &str, lent: &str) {
        let link = HostLink::new(url(link), url(ADDON)).unwrap();
        self.host_gets(HostInput::Lendable {
            conn: SAM,
            id: self.last_mint,
            link,
            lent: Some(Hidden(url(lent))),
        });
    }

    fn links(&self) -> Vec<&SharedLink> {
        self.got
            .iter()
            .filter_map(|output| match output {
                MemberOutput::Link(link) => Some(link),
                _ => None,
            })
            .collect()
    }

    fn claimed(&self) -> bool {
        self.got
            .iter()
            .any(|output| matches!(output, MemberOutput::Claimed))
    }

    fn links_sent(&self) -> usize {
        self.sent
            .iter()
            .filter(|msg| matches!(msg, Down::Link { .. }))
            .count()
    }
}

fn friend() -> MemberSession {
    MemberSession::new("Sam".into(), secret())
}

#[test]
fn a_friend_with_the_same_addon_gets_the_hosts_own_link() {
    let mut room = Room::new(HostSettings::default(), friend(), &[ADDON]);
    room.play(LINK);
    assert!(room.claimed());
    let links = room.links();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].url.as_str(), LINK);
    assert!(!links[0].borrowed);
}

/// The app forgets the host's link whenever a load goes out, so the answer and the link for
/// a load must come after it.
#[test]
fn the_answer_and_the_link_follow_the_load_they_are_about() {
    let mut room = Room::new(HostSettings::default(), friend(), &[ADDON]);
    room.play(LINK);
    let at = |wanted: fn(&MemberOutput) -> bool| room.got.iter().position(wanted).unwrap();
    let load = at(|output| matches!(output, MemberOutput::Load(_)));
    let claimed = at(|output| matches!(output, MemberOutput::Claimed));
    let link = at(|output| matches!(output, MemberOutput::Link(_)));
    assert!(load < claimed && claimed < link, "{load} {claimed} {link}");
}

#[test]
fn a_friend_who_joins_later_gets_it_too() {
    let mut room = Room::new(HostSettings::default(), friend(), &[]);
    room.play(LINK);
    room.member_gets(MemberInput::Addons(vec![url(ADDON)]));
    assert_eq!(room.links().len(), 1);
}

#[test]
fn a_friend_without_the_addon_gets_nothing_unless_the_host_lends() {
    let mut room = Room::new(
        HostSettings::default(),
        friend(),
        &["https://aio.example/stremio/config-xyz/manifest.json"],
    );
    room.play(LINK);
    assert!(!room.claimed());
    assert!(room.links().is_empty());
    assert_eq!(room.links_sent(), 0, "the link never crossed the wire");

    room.host_gets(HostInput::Settings(HostSettings {
        lend: true,
        ..HostSettings::default()
    }));
    assert!(
        room.links().is_empty(),
        "nothing is lent before the file link is known"
    );
    room.resolved(LINK, CDN);
    let links = room.links();
    assert_eq!(links.len(), 1);
    assert!(links[0].borrowed);
    assert_eq!(
        links[0].url.as_str(),
        CDN,
        "the file link, never the addon's"
    );

    // The next film is lent once its file link is known; a late one for the film before isn't.
    let next = "https://aio.example/api/v1/debrid/playback/secret-auth/-/file/tt2/Next.mkv";
    room.play(next);
    room.resolved(LINK, CDN);
    assert_eq!(room.links().len(), 1);
    room.resolved(next, "https://cdn.torbox.example/dl/next/Next.mkv");
    assert_eq!(room.links().len(), 2);
}

#[test]
fn a_lending_host_lends_to_whoever_joins() {
    let lend = HostSettings {
        lend: true,
        ..HostSettings::default()
    };
    let mut room = Room::empty(lend, friend(), &[]);
    room.play(LINK);
    room.join();
    assert!(room.links().is_empty(), "one is found for them first");
    room.resolved(LINK, CDN);
    assert_eq!(room.links().len(), 1);
    assert!(room.links()[0].borrowed);
    assert_eq!(room.links()[0].url.as_str(), CDN);
}

#[test]
fn a_claim_that_does_not_answer_the_offer_gets_nothing() {
    let mut room = Room::new(HostSettings::default(), friend(), &[]);
    room.play(LINK);
    room.host_gets(HostInput::Message {
        conn: SAM,
        msg: Up::Claim {
            revision: 1,
            proof: "0".repeat(64),
        },
    });
    let Some(Down::Load {
        offer: Some(offer), ..
    }) = room.sent.iter().find(|m| matches!(m, Down::Load { .. }))
    else {
        panic!("an offer");
    };
    // Echoing the offer back proves nothing either.
    let echoed = Up::Claim {
        revision: 1,
        proof: offer.clone(),
    };
    room.host_gets(HostInput::Message {
        conn: SAM,
        msg: echoed,
    });
    assert_eq!(room.links_sent(), 0);
}

#[test]
fn a_friends_own_link_from_another_site_is_refused() {
    let mut room = Room::new(HostSettings::default(), friend(), &[ADDON]);
    room.play("https://elsewhere.example/film.mkv");
    assert!(room.claimed());
    assert_eq!(room.links_sent(), 1);
    assert!(
        room.links().is_empty(),
        "not from the addon it answered for"
    );
}

#[test]
fn someone_let_in_by_code_claims_once_they_have_the_secret() {
    let code = code::RoomCode::parse("K7MP4XQR").unwrap();
    let member = MemberSession::with_code("Sam".into(), code);
    let mut room = Room::empty(HostSettings::default(), member, &[ADDON]);
    room.host_gets(HostInput::Code(Some(code)));
    room.play(LINK);
    room.join();
    assert!(
        room.links().is_empty(),
        "nothing before the host lets them in"
    );
    room.host_gets(HostInput::Admit { conn: SAM });
    assert_eq!(room.links().len(), 1);
}

#[test]
fn no_link_ever_prints() {
    let mut room = Room::new(HostSettings::default(), friend(), &[ADDON]);
    room.play(LINK);
    let printed = [
        format!("{:?}", room.host),
        format!("{:?}", room.member),
        format!("{:?}", room.sent),
        format!("{:?}", room.got),
    ];
    for printed in printed {
        assert!(!printed.contains("secret-auth"), "{printed}");
        assert!(!printed.contains("config-abc"), "{printed}");
    }
}

#[test]
fn only_https_links_cross_the_wire() {
    let line = |url: &str| format!(r#"{{"t":"link","revision":1,"url":"{url}","borrowed":true}}"#);
    assert!(decode_down(&line("https://cdn.example/a.mkv")).is_ok());
    assert!(decode_down(&line("http://cdn.example/a.mkv")).is_err());
    assert!(decode_down(&line("file:///etc/passwd")).is_err());
    let claim = r#"{"t":"claim","revision":1,"proof":"zz"}"#;
    assert!(decode_up(claim).is_err());
}

//! The languages tracks and addons name, each in several ways.

/// Each language's two-letter code, then its three-letter ones (ISO 639-2, both the native and
/// the English one where they differ) and others still in use.
const LANGUAGES: &str = "\
aa:aar ab:abk ae:ave af:afr ak:aka am:amh an:arg ar:ara as:asm av:ava ay:aym az:aze ba:bak \
be:bel bg:bul bi:bis bm:bam bn:ben bo:bod:tib br:bre bs:bos ca:cat ce:che ch:cha co:cos cr:cre \
cs:ces:cze cu:chu cv:chv cy:cym:wel da:dan de:deu:ger dv:div dz:dzo ee:ewe el:ell:gre en:eng \
eo:epo es:spa et:est eu:eus:baq fa:fas:per ff:ful fi:fin fj:fij fo:fao fr:fra:fre fy:fry ga:gle \
gd:gla gl:glg gn:grn gu:guj gv:glv ha:hau he:heb:iw hi:hin ho:hmo hr:hrv:scr ht:hat hu:hun \
hy:hye:arm hz:her ia:ina id:ind:in ie:ile ig:ibo ii:iii ik:ipk io:ido is:isl:ice it:ita iu:iku \
ja:jpn jv:jav ka:kat:geo kg:kon ki:kik kj:kua kk:kaz kl:kal km:khm kn:kan ko:kor kr:kau ks:kas \
ku:kur kv:kom kw:cor ky:kir la:lat lb:ltz lg:lug li:lim ln:lin lo:lao lt:lit lu:lub lv:lav \
mg:mlg mh:mah mi:mri:mao mk:mkd:mac ml:mal mn:mon mr:mar ms:msa:may mt:mlt my:mya:bur na:nau \
nb:nob nd:nde ne:nep ng:ndo nl:nld:dut nn:nno no:nor nr:nbl nv:nav ny:nya oc:oci oj:oji om:orm \
or:ori os:oss pa:pan pi:pli pl:pol ps:pus pt:por:pob:pb qu:que rm:roh rn:run ro:ron:rum ru:rus \
rw:kin sa:san sc:srd sd:snd se:sme sg:sag si:sin sk:slk:slo sl:slv sm:smo sn:sna so:som \
sq:sqi:alb sr:srp:scc ss:ssw st:sot su:sun sv:swe sw:swa ta:tam te:tel tg:tgk th:tha ti:tir \
tk:tuk tl:tgl tn:tsn to:ton tr:tur ts:tso tt:tat tw:twi ty:tah ug:uig uk:ukr ur:urd uz:uzb \
ve:ven vi:vie vo:vol wa:wln wo:wol xh:xho yi:yid:ji yo:yor za:zha zh:zho:chi zu:zul";

/// One code for each language, however it is written: `eng`, `EN` and `en-US` are all `en`.
/// Three-letter codes with no shorter one stay as they are. `None` for what names no language,
/// such as `und`.
pub fn language(tag: &str) -> Option<String> {
    let code = tag.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    let known = LANGUAGES
        .split_ascii_whitespace()
        .find(|names| names.split(':').any(|name| name == code))
        .and_then(|names| names.split(':').next());
    if let Some(known) = known {
        return Some(known.to_owned());
    }
    let other = code.len() == 3
        && code.bytes().all(|byte| byte.is_ascii_lowercase())
        && !matches!(code.as_str(), "und" | "mul" | "mis" | "zxx");
    other.then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_to_write_a_language_is_the_same_one() {
        for (one, tags) in [
            ("en", &["en", "ENG", "en-US", " en_GB "][..]),
            ("de", &["de", "deu", "ger"]),
            ("fr", &["fra", "fre", "fr-CA"]),
            ("zh", &["zho", "chi", "zh-Hant"]),
            ("id", &["ind", "in", "id"]),
            ("pt", &["por", "pob", "pb", "pt-BR"]),
            ("nl", &["dut", "nld"]),
            ("fil", &["fil"]),
        ] {
            for tag in tags {
                assert_eq!(language(tag).as_deref(), Some(one), "{tag}");
            }
        }
        for none in ["", "und", "mul", "zxx", "english", "xx", "e1g", "-en"] {
            assert_eq!(language(none), None, "{none}");
        }
    }

    #[test]
    fn no_code_means_two_languages() {
        let codes: Vec<_> = LANGUAGES
            .split_ascii_whitespace()
            .flat_map(|names| names.split(':'))
            .collect();
        let once: std::collections::HashSet<_> = codes.iter().collect();
        assert_eq!(once.len(), codes.len());
        assert!(LANGUAGES.split_ascii_whitespace().count() > 180);
    }
}

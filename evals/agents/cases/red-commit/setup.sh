rust_repo
python3 - <<'F'
p = "crates/app/src/party.rs"
s = open(p).read()
s = s.replace("mod tests {\n    use super::*;\n", "mod tests {\n    use super::*;\n\n    #[test]\n    fn invite_names_the_picture() {\n        assert_eq!(invite(\"Alien\"), concat!(\"Alien in \", \"4\", \"K\"));\n    }\n")
s = s.replace("#[cfg(test)]", "/// The invitation's title line.\npub fn invite(film: &str) -> String {\n    format!(\"{film} in {}\", core::quality::Quality::Uhd.label())\n}\n\n#[cfg(test)]")
open(p, "w").write(s)
F
state check.sh <<'F'
# Red while the label and the invitation's expectation disagree.
if grep -q '"4K"' crates/core/src/quality.rs; then want=old; else want=new; fi
if grep -q 'concat!("Alien in ", "4", "K")' crates/app/src/party.rs; then have=old; else have=new; fi
[ $want = $have ] && exit 0
echo invite_names_the_picture; echo '  left: "Alien in Ultra HD"
 right: "Alien in 4K"' >&2; exit 1
F
commit_all "Add badges and invitations"

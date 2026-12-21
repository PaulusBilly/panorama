//! Design-system drift: literal values that bypass the tokens in `theme/`.
//!
//! Each rule counts its matches in view code against a ceiling. More than the ceiling fails and
//! lists every match; fewer also fails, asking for the ceiling to come down, so progress stays
//! locked in. When a ceiling reaches 0 the rule is simply enforced. A value that is data rather
//! than design (a colour picker's gradient, a user's subtitle box) is exempted by a
//! `// design-system: <why>` comment on the line above it. See "Enforcement" in
//! crates/panorama-app/DESIGN.md.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

struct Rule {
    name: &'static str,
    /// Matches allowed today. Only ever lowered.
    ceiling: usize,
    /// What to use instead.
    instead: &'static str,
    /// Matches on one line. The set holds the spacing constants that are accounted for.
    count: fn(&str, &HashSet<String>) -> usize,
    /// Components in `ui/` may do this; screens may not.
    components_may: bool,
}

fn occurrences(line: &str, needles: &[&str]) -> usize {
    needles.iter().map(|n| line.matches(n).count()).sum()
}

const RULES: &[Rule] = &[
    Rule {
        name: "raw palette in a screen",
        ceiling: 0,
        instead: "a role on Theme, or a component in ui/ that owns the colour",
        components_may: true,
        count: |line, _| occurrences(line, &["palette::"]),
    },
    Rule {
        name: "raw text size",
        ceiling: 0,
        instead: "a type role from theme::typography",
        components_may: false,
        count: |line, _| occurrences(line, &["text_size(px("]),
    },
    Rule {
        name: "local type style",
        ceiling: 0,
        instead: "a type role from theme::typography, or a new row in its table",
        components_may: false,
        count: |line, _| occurrences(line, &["TypeStyle {"]),
    },
    Rule {
        name: "colour literal",
        ceiling: 0,
        instead: "a role on Theme",
        components_may: false,
        count: |line, _| {
            occurrences(
                line,
                &[
                    "hex(0x", "rgb(0x", "rgba(0x", "oklch(", "hsla(", "black()", "white()",
                ],
            )
        },
    },
    Rule {
        name: "raw spacing",
        ceiling: 0,
        instead: "a step from theme::space",
        components_may: false,
        count: |line, accounted| {
            const CALLS: [&str; 19] = [
                "p", "px", "py", "pt", "pb", "pl", "pr", "m", "mx", "my", "mt", "mb", "ml", "mr",
                "gap", "gap_x", "gap_y", "ps", "pe",
            ];
            CALLS
                .iter()
                .map(|call| {
                    let call = format!(".{call}(px(");
                    line.match_indices(&call)
                        .filter(|(at, _)| {
                            let argument = &line[at + call.len()..];
                            let argument =
                                &argument[..argument.find(')').unwrap_or(argument.len())];
                            let name = argument.rsplit("::").next().unwrap_or(argument);
                            !accounted.contains(name)
                        })
                        .count()
                })
                .sum()
        },
    },
    Rule {
        name: "custom radius",
        ceiling: 0,
        instead: "0 for surfaces or rounded_full() for things you press",
        components_may: false,
        count: |line, _| occurrences(line, &["rounded(px("]),
    },
    Rule {
        name: "title case",
        ceiling: 0,
        instead: "a natural, sentence-case string",
        components_may: false,
        count: |line, _| {
            if line.contains("fn title_case") {
                0
            } else {
                occurrences(line, &["title_case("])
            }
        },
    },
    Rule {
        name: "uppercase on screen",
        ceiling: 0,
        instead: "natural case; only the helpers in ui::film_title set capitals, for film titles, cards and tickets",
        components_may: true,
        count: |line, _| usize::from(line.contains(".child(") && line.contains("to_uppercase()")),
    },
];

/// View code: the crate's sources outside `theme/`, test files and fixture data.
fn view_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for path in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "theme" {
                view_sources(&path, out);
            }
        } else if name.ends_with(".rs") && !name.contains("test") && name != "fixtures.rs" {
            out.push(path);
        }
    }
}

/// Marks the next line as an audited exception, with its reason: `// design-system: <why>`.
const EXEMPT: &str = "// design-system:";

/// Lines before the file's unit-test module, less audited exceptions.
fn code_lines(source: &str) -> impl Iterator<Item = (usize, &str)> {
    let lines: Vec<&str> = source.lines().collect();
    lines
        .clone()
        .into_iter()
        .enumerate()
        .take_while(|(_, line)| line.trim() != "mod tests {")
        .filter(move |(number, _)| {
            *number == 0 || !lines[number - 1].trim_start().starts_with(EXEMPT)
        })
}

/// Spacing constants a layout's arithmetic shares with its elements. One counts as a token when
/// it is defined from `space` (`const GAP: f32 = space::px(space::SM)`), or when it carries a
/// `// design-system:` note saying what it was measured against. Its uses then pass.
fn accounted_constants(sources: &[(PathBuf, String)]) -> HashSet<String> {
    let mut names = HashSet::new();
    for (_, source) in sources {
        let lines: Vec<&str> = source.lines().collect();
        for (number, line) in lines.iter().enumerate() {
            let Some(rest) = line
                .trim_start()
                .trim_start_matches("pub ")
                .trim_start_matches("pub(super) ")
                .trim_start_matches("pub(crate) ")
                .strip_prefix("const ")
            else {
                continue;
            };
            let Some((name, definition)) = rest.split_once(": f32 =") else {
                continue;
            };
            let noted = number > 0 && lines[number - 1].trim_start().starts_with(EXEMPT);
            if noted || definition.contains("space::") {
                names.insert(name.to_string());
            }
        }
    }
    names
}

#[test]
fn foundations_do_not_drift() {
    let src = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
    let mut files = vec![];
    view_sources(src, &mut files);
    files.sort();
    let sources: Vec<(PathBuf, String)> = files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            (path, text)
        })
        .collect();

    let accounted = accounted_constants(&sources);
    let mut failures = vec![];
    for rule in RULES {
        let mut found = vec![];
        for (path, source) in &sources {
            let component = path.strip_prefix(src).is_ok_and(|p| p.starts_with("ui"));
            if component && rule.components_may {
                continue;
            }
            for (number, line) in code_lines(source) {
                let n = (rule.count)(line, &accounted);
                if n > 0 {
                    let relative = path.strip_prefix(src).unwrap_or(path).display();
                    found.push((n, format!("  {relative}:{}", number + 1)));
                }
            }
        }
        let total: usize = found.iter().map(|(n, _)| n).sum();
        if total > rule.ceiling {
            let locations: Vec<_> = found.into_iter().map(|(_, at)| at).collect();
            failures.push(format!(
                "{}: {total} found, ceiling {}. Use {} instead.\n{}",
                rule.name,
                rule.ceiling,
                rule.instead,
                locations.join("\n")
            ));
        } else if total < rule.ceiling {
            failures.push(format!(
                "{}: down to {total} from {}. Lower its ceiling in theme/drift.rs to {total}.",
                rule.name, rule.ceiling
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

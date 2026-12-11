//! ClueLight: setup's user-facing text names the product ClueHost. "Rubylight" stays only where
//! it means stock Rubylight, its shared drivers or the upstream project. This test reads
//! setup's sources and fails on any other "Rubylight" in a string, so a string an upstream
//! release adds is caught at the merge.

use std::path::Path;

/// Files whose every "Rubylight" means stock Rubylight.
const STOCK_FILES: [&str; 2] = ["cluelight_drivers.rs", "cluelight_owner.rs"];

/// Lines (by file and a piece of their text) whose "Rubylight" means stock Rubylight, its
/// drivers or the upstream project.
const KEPT: [(&str, &str); 8] = [
    ("gpu.rs", "Rubylight 2.6.x"),
    ("uninstall.rs", "Removing the Rubylight display driver"),
    ("uninstall.rs", "\"Rubylight display\""),
    (
        "uninstall.rs",
        "Removing the Rubylight virtual gamepad driver",
    ),
    ("uninstall.rs", "\"Rubylight virtual gamepad\""),
    (
        "uninstall.rs",
        "Rubylight's own display and virtual gamepad drivers",
    ),
    ("uninstall.rs", "the drivers stay installed for Rubylight"),
    ("cluelight_branding.rs", ""),
];

/// Whether `literal` names the product: "Rubylight" as a word, not a part of a name such as
/// `RubylightService`, `Rubylight.lnk` or `Program Files\Rubylight`.
fn names_the_product(literal: &str) -> bool {
    let bytes = literal.as_bytes();
    literal.match_indices("Rubylight").any(|(at, word)| {
        let before = at.checked_sub(1).map(|i| bytes[i]);
        let after = bytes.get(at + word.len()).copied();
        let after_next = bytes.get(at + word.len() + 1).copied();
        let part = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        !before.is_some_and(|b| part(b) || b == b'\\')
            && !after.is_some_and(part)
            && !(after == Some(b'.') && after_next.is_some_and(part))
    })
}

/// The string literals on a line of code, a trailing comment left out.
fn literals(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut start = None;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match (start, c) {
            (None, '/') if line[i..].starts_with("//") => break,
            (None, '"') => start = Some(i + 1),
            (Some(_), '\\') if !escaped => {
                escaped = true;
                continue;
            }
            (Some(from), '"') if !escaped => {
                found.push(&line[from..i]);
                start = None;
            }
            _ => {}
        }
        escaped = false;
    }
    found
}

fn visit(dir: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "tests") {
                visit(&path, found);
            }
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".rs")
            || name == "tests.rs"
            || name.ends_with("_tests.rs")
            || STOCK_FILES.contains(&name.as_str())
        {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (number, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//")
                || KEPT
                    .iter()
                    .any(|(file, piece)| *file == name && line.contains(piece))
            {
                continue;
            }
            if literals(line).into_iter().any(names_the_product) {
                found.push(format!(
                    "{}:{}: {}",
                    path.display(),
                    number + 1,
                    line.trim()
                ));
            }
        }
    }
}

#[test]
fn setup_names_the_product_cluehost() {
    let mut found = Vec::new();
    visit(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    assert!(
        found.is_empty(),
        "these strings name the product Rubylight; say ClueHost (crate::cluelight_identity::PRODUCT), or add them to KEPT if they mean stock Rubylight:\n{}",
        found.join("\n")
    );
    assert_eq!(crate::cluelight_identity::PRODUCT, "ClueLight");
}

/// The host's tray notices: they name the product too, so an upstream merge that brings
/// "Rubylight" back to one is caught here (the host crate's own tests need libclang to build).
#[test]
fn the_hosts_tray_notices_name_cluehost() {
    let stream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../host/stream/src");
    let mut notices = 0;
    let mut found = Vec::new();
    for name in ["maintenance.rs", "multiclient.rs"] {
        let text = std::fs::read_to_string(stream.join(name)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (start, line) in lines.iter().enumerate() {
            if !line.contains("tray::notify") {
                continue;
            }
            notices += 1;
            for (offset, call) in lines[start..].iter().enumerate() {
                if !call.trim_start().starts_with("//")
                    && literals(call).into_iter().any(names_the_product)
                {
                    found.push(format!("{name}:{}: {}", start + offset + 1, call.trim()));
                }
                if call.trim() == ");" {
                    break;
                }
            }
        }
    }
    assert!(
        notices >= 3,
        "found {notices} tray notices; the test no longer finds them"
    );
    assert!(
        found.is_empty(),
        "these tray notices name the product Rubylight; say ClueHost:\n{}",
        found.join("\n")
    );
}

#[test]
fn only_the_product_word_counts() {
    for product in [
        "Install Rubylight",
        "Rubylight is installed",
        "Rubylight's files",
        "not Rubylight.",
        "(Rubylight)",
    ] {
        assert!(names_the_product(product), "{product}");
    }
    for name in [
        "RubylightService",
        "Rubylight.lnk",
        r"C:\\Program Files\\Rubylight",
        "ButterpolloRubylight",
        "rubylight-setup.exe",
    ] {
        assert!(!names_the_product(name), "{name}");
    }
    assert_eq!(
        literals(r#"bail!("a \"b\" c", x) // "not this""#),
        [r#"a \"b\" c"#]
    );
}

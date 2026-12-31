//! Ari's words in the user's language, from the compiled translations in
//! `po/`. Read here rather than by the system's gettext, which Windows
//! doesn't have.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use tracing::warn;

const DOMAIN: &str = "ari-desktop";

static WORDS: OnceLock<Words> = OnceLock::new();

struct Words {
    languages: Vec<String>,
    /// None in English, which the source is written in.
    catalog: Option<Catalog>,
}

/// Use the first of `languages` Ari's windows are translated into. They're
/// the user's, most wanted first, as the system names them ("it_IT.UTF-8",
/// "it-IT"). Until this is called every word is in English.
///
/// The translations are in `share/locale` beside the folder this runs from:
/// `/usr` or `/app` once installed on Linux, and `target/` in development.
pub fn init(languages: Vec<String>) {
    let locales = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("share").join("locale")));
    let Some(locales) = locales else {
        warn!("can't find where Ari is installed; the window will be in English");
        return;
    };
    let catalog = languages
        .iter()
        .map(|name| Lookup::of(name, &locales))
        .find_map(|lookup| match lookup {
            Lookup::English => Some(None),
            Lookup::Found(catalog) => Some(Some(catalog)),
            Lookup::Missing => None,
        })
        .flatten();
    let _ = WORDS.set(Words { languages, catalog });
}

/// The user's languages, as [`init`] was given them.
pub fn languages() -> &'static [String] {
    WORDS.get().map_or(&[], |words| &words.languages)
}

fn catalog() -> Option<&'static Catalog> {
    WORDS.get()?.catalog.as_ref()
}

/// `message` in the user's language.
pub fn gettext(message: &str) -> String {
    catalog()
        .and_then(|catalog| catalog.get(message))
        .unwrap_or(message)
        .to_string()
}

/// `one` or `many` for `n` things, in the user's language.
pub fn ngettext(one: &str, many: &str, n: u32) -> String {
    catalog()
        .and_then(|catalog| catalog.plural(one, n))
        .unwrap_or(if n == 1 { one } else { many })
        .to_string()
}

/// `bytes` as people write a size: "1.1 GB".
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return ngettext("{} byte", "{} bytes", bytes as u32).replace("{}", &bytes.to_string());
    }
    let mut size = bytes as f64 / 1000.0;
    let mut unit = 0;
    // From what it rounds to: 999,999 bytes is 1.0 MB, never 1000.0 kB.
    while size >= 999.95 && unit + 1 < UNITS.len() {
        size /= 1000.0;
        unit += 1;
    }
    // Translators: what goes before a number's decimals, as in 1.1 GB.
    let point = gettext(".");
    format!("{size:.1}\u{a0}{}", UNITS[unit]).replace('.', &point)
}

enum Lookup {
    English,
    Found(Catalog),
    Missing,
}

impl Lookup {
    fn of(name: &str, locales: &Path) -> Self {
        let name = name.split(['.', '@']).next().unwrap_or(name);
        let name = name.replace('-', "_");
        let code = name.split('_').next().unwrap_or(&name);
        if matches!(code, "en" | "C" | "POSIX") {
            return Self::English;
        }
        for name in [name.as_str(), code] {
            let path = locales
                .join(name)
                .join("LC_MESSAGES")
                .join(format!("{DOMAIN}.mo"));
            let Ok(file) = std::fs::read(&path) else {
                continue;
            };
            match Catalog::parse(&file) {
                Some(catalog) => return Self::Found(catalog),
                None => warn!(path = %path.display(), "a translation that won't read"),
            }
        }
        Self::Missing
    }
}

/// One language's compiled translations: a `.mo` file.
struct Catalog {
    /// Each message's translations, one for each of the language's plurals.
    messages: HashMap<String, Vec<String>>,
    /// Which plural a number takes, as the file's C expression in `n`.
    plural: Option<String>,
}

impl Catalog {
    fn parse(file: &[u8]) -> Option<Self> {
        let word = |at: usize| -> Option<[u8; 4]> { file.get(at..at + 4)?.try_into().ok() };
        let read: fn([u8; 4]) -> u32 = match u32::from_le_bytes(word(0)?) {
            0x9504_12de => u32::from_le_bytes,
            0xde12_0495 => u32::from_be_bytes,
            _ => return None,
        };
        let number = |at: usize| Some(read(word(at)?) as usize);
        let text = |table: usize, index: usize| -> Option<&str> {
            let (length, start) = (number(table + index * 8)?, number(table + index * 8 + 4)?);
            std::str::from_utf8(file.get(start..start.checked_add(length)?)?).ok()
        };
        let (count, sources, translations) = (number(8)?, number(12)?, number(16)?);
        let mut messages = HashMap::new();
        for index in 0..count {
            // A message with a plural has both here, the singular first.
            let source = text(sources, index)?.split('\0').next()?;
            let translated = text(translations, index)?.split('\0');
            messages.insert(source.to_string(), translated.map(str::to_string).collect());
        }
        let plural = messages
            .get("")
            .and_then(|header: &Vec<String>| header.first())
            .and_then(|header| {
                let forms = header
                    .lines()
                    .find_map(|line| line.strip_prefix("Plural-Forms:"))?;
                let (_, rule) = forms.split_once("plural=")?;
                Some(rule.trim().trim_end_matches(';').to_string())
            });
        Some(Self { messages, plural })
    }

    fn get(&self, message: &str) -> Option<&str> {
        let translated = self.messages.get(message)?.first()?;
        (!translated.is_empty()).then_some(translated)
    }

    fn plural(&self, one: &str, n: u32) -> Option<&str> {
        let forms = self.messages.get(one)?;
        let form = Rule::evaluate(self.plural.as_deref()?, n)?;
        let translated = forms.get(usize::try_from(form).ok()?)?;
        (!translated.is_empty()).then_some(translated)
    }
}

/// A plural rule being worked out for one number: a C expression, from the
/// loosest operator in to the tightest.
struct Rule<'a> {
    left: &'a str,
    n: u64,
}

/// C's two-sided operators, loosest first. In each group the longer names
/// come before those they start with.
const OPERATORS: [&[&str]; 6] = [
    &["||"],
    &["&&"],
    &["==", "!="],
    &["<=", ">=", "<", ">"],
    &["+", "-"],
    &["*", "/", "%"],
];

impl<'a> Rule<'a> {
    fn evaluate(rule: &'a str, n: u32) -> Option<u64> {
        let mut rule = Self {
            left: rule,
            n: n.into(),
        };
        let value = rule.choice()?;
        rule.left.trim().is_empty().then_some(value)
    }

    fn take(&mut self, token: &str) -> bool {
        match self.left.trim_start().strip_prefix(token) {
            Some(rest) => {
                self.left = rest;
                true
            }
            None => false,
        }
    }

    fn choice(&mut self) -> Option<u64> {
        let condition = self.binary(0)?;
        if !self.take("?") {
            return Some(condition);
        }
        let yes = self.choice()?;
        if !self.take(":") {
            return None;
        }
        let no = self.choice()?;
        Some(if condition == 0 { no } else { yes })
    }

    fn binary(&mut self, level: usize) -> Option<u64> {
        let Some(operators) = OPERATORS.get(level) else {
            return self.single();
        };
        let mut left = self.binary(level + 1)?;
        while let Some(operator) = operators.iter().find(|operator| self.take(operator)) {
            let right = self.binary(level + 1)?;
            left = match *operator {
                "||" => u64::from(left != 0 || right != 0),
                "&&" => u64::from(left != 0 && right != 0),
                "==" => u64::from(left == right),
                "!=" => u64::from(left != right),
                "<=" => u64::from(left <= right),
                ">=" => u64::from(left >= right),
                "<" => u64::from(left < right),
                ">" => u64::from(left > right),
                "+" => left.checked_add(right)?,
                "-" => left.checked_sub(right)?,
                "*" => left.checked_mul(right)?,
                "/" => left.checked_div(right)?,
                _ => left.checked_rem(right)?,
            };
        }
        Some(left)
    }

    fn single(&mut self) -> Option<u64> {
        if self.take("(") {
            let value = self.choice()?;
            return self.take(")").then_some(value);
        }
        if self.take("!") {
            return Some(u64::from(self.single()? == 0));
        }
        if self.take("n") {
            return Some(self.n);
        }
        let left = self.left.trim_start();
        let digits = left.len() - left.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let value = left[..digits].parse().ok()?;
        self.left = &left[digits..];
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "Content-Type: text/plain; charset=UTF-8\n\
                          Plural-Forms: nplurals=2; plural=(n != 1);\n";

    /// A `.mo` file of `messages`, laid out as msgfmt does.
    fn compiled(messages: &[(&str, &str)]) -> Vec<u8> {
        let count = messages.len();
        let sources = messages.iter().map(|(source, _)| *source);
        let translations = messages.iter().map(|(_, translation)| *translation);
        let (mut table, mut strings) = (Vec::new(), Vec::new());
        for text in sources.chain(translations) {
            table.extend([text.len(), 28 + count * 16 + strings.len()]);
            strings.extend(text.bytes().chain([0]));
        }
        [0x9504_12de, 0, count, 28, 28 + count * 8, 0, 0]
            .into_iter()
            .chain(table)
            .flat_map(|word| (word as u32).to_le_bytes())
            .chain(strings)
            .collect()
    }

    fn italian() -> Catalog {
        let file = compiled(&[
            ("", HEADER),
            ("Listening…", "In ascolto…"),
            ("Not yet", ""),
            ("{} skill\0{} skills", "{} abilità sola\0{} abilità"),
        ]);
        Catalog::parse(&file).unwrap()
    }

    #[test]
    fn a_message_is_translated_unless_it_has_no_translation() {
        let italian = italian();
        assert_eq!(italian.get("Listening…"), Some("In ascolto…"));
        assert_eq!(italian.get("Not yet"), None);
        assert_eq!(italian.get("Never seen"), None);
    }

    #[test]
    fn a_count_takes_its_language_s_plural() {
        let italian = italian();
        assert_eq!(italian.plural("{} skill", 1), Some("{} abilità sola"));
        assert_eq!(italian.plural("{} skill", 0), Some("{} abilità"));
        assert_eq!(italian.plural("{} skill", 5), Some("{} abilità"));
    }

    #[test]
    fn a_file_that_isn_t_a_translation_is_refused() {
        assert!(Catalog::parse(b"").is_none());
        assert!(Catalog::parse(b"not a translation at all").is_none());
        // Cut short, so its strings aren't there.
        assert!(Catalog::parse(&compiled(&[("", HEADER)])[..40]).is_none());
    }

    #[test]
    fn plural_rules_are_worked_out_as_c_does() {
        let forms = |rule, numbers: &[u32]| -> Vec<Option<u64>> {
            numbers.iter().map(|n| Rule::evaluate(rule, *n)).collect()
        };
        let polish = "(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2)";
        assert_eq!(
            forms(polish, &[1, 2, 5, 12, 22, 112]),
            [Some(0), Some(1), Some(2), Some(2), Some(1), Some(2)]
        );
        assert_eq!(forms("0", &[1, 9]), [Some(0), Some(0)]);
        assert_eq!(forms("!(n > 1)", &[1, 2]), [Some(1), Some(0)]);
        assert_eq!(forms("n %", &[1]), [None]);
        assert_eq!(forms("n / 0", &[1]), [None]);
        assert_eq!(forms("n n", &[1]), [None]);
    }

    #[test]
    fn the_first_language_ari_has_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let messages = dir.path().join("it").join("LC_MESSAGES");
        std::fs::create_dir_all(&messages).unwrap();
        std::fs::write(messages.join("ari-desktop.mo"), compiled(&[("", HEADER)])).unwrap();
        for name in ["it", "it_IT.UTF-8", "it-IT"] {
            assert!(matches!(Lookup::of(name, dir.path()), Lookup::Found(_)));
        }
        for name in ["en_GB.UTF-8", "en-GB", "C"] {
            assert!(matches!(Lookup::of(name, dir.path()), Lookup::English));
        }
        assert!(matches!(Lookup::of("mt_MT", dir.path()), Lookup::Missing));
    }

    #[test]
    fn sizes_are_written_in_the_unit_that_fits() {
        assert_eq!(size(1), "1 byte");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(1_000), "1.0\u{a0}kB");
        assert_eq!(size(999_999), "1.0\u{a0}MB");
        assert_eq!(size(71_260_000), "71.3\u{a0}MB");
        assert_eq!(size(1_100_000_000), "1.1\u{a0}GB");
    }
}

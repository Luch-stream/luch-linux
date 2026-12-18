//! The copy of a phone's contacts and recent calls (PROTOCOL.md 4r, "Contacts and recent calls"), as a car keeps one
//! over Bluetooth: put together from the phone's `contacts` parts, kept in a file only its person reads
//! (`$XDG_DATA_HOME/luch/contacts/<receiver id>.json`, 0600), searched by the Call window, deleted when the phone's
//! pairing is forgotten or its setting leaves `voice`. Nothing of it goes into a log: a book is told by its counts.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Number {
    pub n: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Contact {
    pub name: String,
    pub numbers: Vec<Number>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub star: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Recent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    pub dir: String,
    pub end: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

/// The copy as it is kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Book {
    pub tag: String,
    pub contacts: Vec<Contact>,
    /// None: the phone may not read its call log.
    #[serde(default)]
    pub recent: Option<Vec<Recent>>,
}

impl Book {
    /// The counts, for the log.
    pub fn counts(&self) -> String {
        match &self.recent {
            Some(r) => format!("{} contacts, {} recent", self.contacts.len(), r.len()),
            None => format!("{} contacts", self.contacts.len()),
        }
    }

    /// The contact's name for a number, when the copy has it.
    pub fn name_of(&self, number: &str) -> Option<&str> {
        let d = digits(number);
        if d.len() < 7 {
            return None;
        }
        self.contacts
            .iter()
            .find(|c| c.numbers.iter().any(|n| same(&digits(&n.n), &d)))
            .map(|c| c.name.as_str())
    }
}

/// The parts of one tag as they come; a list of another tag starts over.
#[derive(Default)]
pub struct Parts {
    tag: String,
    parts: usize,
    got: BTreeMap<usize, Vec<Contact>>,
    recent: Option<Vec<Recent>>,
}

impl Parts {
    /// A `contacts` `list` line: the whole book once its last part came.
    pub fn add(&mut self, v: &Value) -> Option<Book> {
        let tag = v["tag"].as_str()?;
        let parts = v["parts"].as_u64()? as usize;
        let part = v["part"].as_u64()? as usize;
        if part >= parts || parts > 1000 {
            return None;
        }
        if tag != self.tag || parts != self.parts {
            *self = Parts {
                tag: tag.into(),
                parts,
                ..Default::default()
            };
        }
        let contacts: Vec<Contact> = serde_json::from_value(v["contacts"].clone()).ok()?;
        if part == 0 {
            self.recent = v
                .get("recent")
                .and_then(|r| serde_json::from_value(r.clone()).ok());
        }
        self.got.insert(part, contacts);
        if self.got.len() < self.parts {
            return None;
        }
        let book = Book {
            tag: self.tag.clone(),
            contacts: std::mem::take(&mut self.got)
                .into_values()
                .flatten()
                .collect(),
            recent: self.recent.take(),
        };
        *self = Parts::default();
        Some(book)
    }
}

fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

/// The same number when the last digits agree (a national and an international form of one).
fn same(a: &str, b: &str) -> bool {
    let n = a.len().min(b.len()).min(10);
    n >= 7 && a[a.len() - n..] == b[b.len() - n..]
}

/// Where the copies live.
pub fn dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share")))?;
    Some(base.join("luch").join("contacts"))
}

fn file(dir: &Path, id: &str) -> Option<PathBuf> {
    // A receiver id is a UUID; anything else is no file name.
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then(|| dir.join(format!("{id}.json")))
}

pub fn load(dir: &Path, id: &str) -> Option<Book> {
    let text = std::fs::read(file(dir, id)?).ok()?;
    serde_json::from_slice(&text).ok()
}

/// Written whole to a file only its owner reads, then put in place.
pub fn save(dir: &Path, id: &str, book: &Book) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt, os::unix::fs::PermissionsExt};
    let path = file(dir, id).ok_or_else(|| std::io::Error::other("no such phone"))?;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let tmp = path.with_extension("json.part");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(&serde_json::to_vec(book)?)?;
    f.sync_all()?;
    std::fs::rename(tmp, path)
}

pub fn remove(dir: &Path, id: &str) -> bool {
    file(dir, id).is_some_and(|p| std::fs::remove_file(p).is_ok())
}

/// One number of a contact that a search found.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Hit {
    pub name: String,
    pub number: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub star: bool,
}

/// The contacts `q` finds, at most `limit` numbers: by the digits of a number when `q` has three or more and
/// nothing else, else by every word of it at the start of a word of the name (any case). Favourites first, then
/// the name's order. An empty `q`: the favourites.
pub fn find(book: &Book, q: &str, limit: usize) -> Vec<Hit> {
    let q = q.trim();
    let qd = digits(q);
    let by_number = qd.len() >= 3 && q.chars().all(|c| c.is_ascii_digit() || "+-() ".contains(c));
    let words: Vec<String> = q
        .to_lowercase()
        .split_whitespace()
        .map(String::from)
        .collect();
    let name_fits = |name: &str| {
        let lower = name.to_lowercase();
        let parts: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        words
            .iter()
            .all(|w| parts.iter().any(|p| p.starts_with(w.as_str())))
    };
    let mut out: Vec<Hit> = Vec::new();
    for c in &book.contacts {
        for n in &c.numbers {
            let fits = if q.is_empty() {
                c.star
            } else if by_number {
                digits(&n.n).contains(&qd)
            } else {
                name_fits(&c.name)
            };
            if fits {
                out.push(Hit {
                    name: c.name.clone(),
                    number: n.n.clone(),
                    kind: n.kind.clone(),
                    star: c.star,
                });
            }
        }
    }
    out.sort_by(|a, b| {
        b.star
            .cmp(&a.star)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(name: &str) -> Value {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../luch-proto/protocol/examples/contacts/"
        );
        serde_json::from_str(&std::fs::read_to_string(format!("{p}{name}.json")).unwrap()).unwrap()
    }

    /// The protocol's two parts make one book; another tag in the middle starts over.
    #[test]
    fn the_parts_of_one_tag_make_the_book() {
        let mut p = Parts::default();
        let first = example("list");
        let second = example("list-no-recent");
        assert!(p.add(&first).is_none());
        let book = p.add(&second).unwrap();
        assert_eq!(book.tag, "b3f1c0");
        assert_eq!(book.contacts.len(), 2);
        assert_eq!(book.recent.as_ref().unwrap().len(), 2);
        assert_eq!(book.counts(), "2 contacts, 2 recent");
        // A part of another tag drops what came of the first.
        let mut other = first.clone();
        other["tag"] = "zz".into();
        assert!(p.add(&first).is_none());
        assert!(p.add(&other).is_none());
        assert!(p.add(&second).is_none());
        // Both parts of one tag in a row: whole.
        let mut other2 = second.clone();
        other2["tag"] = "zz".into();
        assert!(p.add(&other).is_none());
        assert_eq!(p.add(&other2).unwrap().tag, "zz");
    }

    #[test]
    fn a_search_finds_by_the_start_of_a_name_or_by_digits() {
        let mut p = Parts::default();
        p.add(&example("list"));
        let mut book = p.add(&example("list-no-recent")).unwrap();
        book.contacts.push(Contact {
            name: "Анна Петрова".into(),
            numbers: vec![Number {
                n: "8 (901) 078-94-32".into(),
                kind: Some("mobile".into()),
            }],
            star: false,
        });
        let names = |q: &str| -> Vec<String> {
            find(&book, q, 20)
                .into_iter()
                .map(|h| format!("{} {}", h.name, h.number))
                .collect()
        };
        assert_eq!(names("al"), ["Alice +15550100", "Alice +15550101"]);
        assert_eq!(names("пет"), ["Анна Петрова 8 (901) 078-94-32"]);
        assert_eq!(names("анна пе"), ["Анна Петрова 8 (901) 078-94-32"]);
        assert_eq!(names("ice"), Vec::<String>::new());
        assert_eq!(names("0102"), ["Bob +15550102"]);
        assert_eq!(names("78-94"), ["Анна Петрова 8 (901) 078-94-32"]);
        // Nothing asked: the favourites.
        assert_eq!(names("").len(), 2);
        assert_eq!(find(&book, "a", 1).len(), 1);
        // A number in another form is the same contact.
        assert_eq!(book.name_of("+7 901 078 94 32"), Some("Анна Петрова"));
        assert_eq!(book.name_of("12"), None);
    }

    #[test]
    fn the_copy_is_its_owners_alone_and_goes_when_removed() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("luch-book-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let id = "8822c1f2-b71c-35db-be16-0c611e3ef1f5";
        let mut p = Parts::default();
        p.add(&example("list"));
        let book = p.add(&example("list-no-recent")).unwrap();
        save(&d, id, &book).unwrap();
        let f = d.join(format!("{id}.json"));
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&d).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(load(&d, id), Some(book));
        assert!(save(&d, "../x", &Book::default()).is_err());
        assert!(remove(&d, id));
        assert!(load(&d, id).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}

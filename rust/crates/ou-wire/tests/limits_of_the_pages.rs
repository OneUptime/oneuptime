//! What a page lets a person do, the server takes (#18799). Both keep to the same limits: the
//! page reads a number of `packages/Common`, the server has a constant of the same name. A
//! smaller one here refuses what the page allowed, or leaves out a part and says nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::path::{Component, Path, PathBuf};

/// Numbers a page keeps to without reading them: it selects as many records as Select All loads,
/// and has a function of `packages/Common` check a text.
const NOT_READ_BY_A_PAGE: [&str; 2] = ["MAX_ACCESS_LOG_FORMAT_LENGTH", "USED_BY_BULK_MAX_RECORDS"];

/// Constants of the server that have the name of a page's number and are meant to differ.
const OF_ITS_OWN: [(&str, &str); 2] = [
    // The page offers a year. The server takes a day more, for the time zone of who picks it.
    (
        "MAX_ACCEPTANCE_IN_DAYS",
        "rust/crates/ou-domain-platform/src/security_data_hooks/data_security_issue",
    ),
    // What the check of a host reads, not the walk that a person starts on a device's page.
    ("SNMP_WALK_MAX_OIDS", "rust/crates/ou-probe/src/host/snmp"),
];

/// The constants that some files declare: by name, and by file without its extension, what each
/// is said to be.
#[derive(Default)]
struct Constants(HashMap<String, BTreeMap<String, String>>);

impl Constants {
    fn read(&mut self, file: &str, text: &str) {
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            let rest_of_text = &text[at..];
            at += line.len();
            let Some((before, _)) = line.split_once("const ") else {
                continue;
            };
            let is_declared = match before.trim() {
                "" | "export" => true,
                visibility => visibility.starts_with("pub"),
            };
            let declared = &rest_of_text[before.len() + "const ".len()..];
            let name = declared.split([':', '=', ' ']).next().unwrap_or_default();
            let statement = declared.split(';').next().unwrap_or_default();
            if let (true, true, Some((_, said))) =
                (is_declared, is_constant(name), statement.split_once('='))
            {
                self.0
                    .entry(name.to_string())
                    .or_default()
                    .insert(file.to_string(), said.trim().to_string());
            }
        }
    }

    fn files_with(&self, name: &str) -> impl Iterator<Item = &String> {
        self.0.get(name).into_iter().flat_map(BTreeMap::keys)
    }

    /// What `name` comes to in `file`: numbers and other constants, multiplied. None for what is
    /// no number.
    fn value(&self, name: &str, file: &str) -> Option<f64> {
        let declared = self.0.get(name)?;
        let said = declared.get(file).or_else(|| {
            let mut elsewhere = declared.values();
            elsewhere.next().filter(|_| elsewhere.next().is_none())
        })?;
        said.split('*')
            .map(|factor| {
                let factor = factor.trim();
                let number = factor.replace('_', "").parse().ok();
                number.or_else(|| self.value(factor, file).filter(|_| factor != name))
            })
            .product()
    }
}

fn is_constant(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// The constants that `text`, the file at `place`, imports, each with the file it comes from.
fn imported(place: &Path, text: &str) -> Vec<(String, String)> {
    const FROM: &str = "} from \"";
    let mut found = Vec::new();
    for (at, _) in text.match_indices(FROM) {
        let source = text[at + FROM.len()..].split('"').next().unwrap_or("");
        let source = match source.strip_prefix("Common/") {
            Some(of_common) => Path::new("packages/Common").join(of_common),
            None if source.starts_with('.') => place.with_file_name(source),
            None => continue,
        };
        let mut file = PathBuf::new();
        for part in source.components() {
            match part {
                Component::ParentDir => drop(file.pop()),
                Component::CurDir => {}
                part => file.push(part),
            }
        }
        let names = text[..at].rsplit('{').next().unwrap_or_default();
        for name in names
            .split([',', ' ', '\n'])
            .filter(|name| is_constant(name))
        {
            found.push((name.to_string(), file.to_string_lossy().into_owned()));
        }
    }
    found
}

/// Reads the source files below `folder`, each with its path in the repository.
fn read_files(
    root: &Path,
    folder: &Path,
    read: &mut impl FnMut(&Path, &str),
) -> Result<(), Box<dyn Error>> {
    for entry in std::fs::read_dir(root.join(folder))? {
        let entry = entry?;
        let place = folder.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            read_files(root, &place, read)?;
        } else if place.extension().is_some_and(|extension| {
            ["rs", "ts", "tsx"]
                .iter()
                .any(|source| extension == *source)
        }) {
            read(&place, &std::fs::read_to_string(entry.path())?);
        }
    }
    Ok(())
}

/// The `src` folders of what lies in `folder`.
fn sources_in(root: &Path, folder: &str) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(root.join(folder))? {
        let source = Path::new(folder).join(entry?.file_name()).join("src");
        if root.join(&source).is_dir() {
            sources.push(source);
        }
    }
    Ok(sources)
}

#[test]
fn the_server_keeps_to_the_limits_of_the_pages() -> Result<(), Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let without_extension = |place: &Path| place.with_extension("").to_string_lossy().into_owned();

    let mut of_the_pages = Constants::default();
    for folder in ["packages/Common/Types", "packages/Common/Utils"] {
        read_files(&root, Path::new(folder), &mut |place, text| {
            of_the_pages.read(&without_extension(place), text);
        })?;
    }
    let mut of_the_server = Constants::default();
    for folder in sources_in(&root, "rust/crates")? {
        read_files(&root, &folder, &mut |place, text| {
            of_the_server.read(&without_extension(place), text);
        })?;
    }

    let mut shared: BTreeSet<(String, String)> = BTreeSet::new();
    for name in NOT_READ_BY_A_PAGE {
        let files = of_the_pages.files_with(name);
        shared.extend(files.map(|file| (name.to_string(), file.clone())));
    }
    let mut pages = sources_in(&root, "packages/App/FeatureSet")?;
    pages.push(PathBuf::from("packages/Common/UI"));
    for folder in pages {
        read_files(&root, &folder, &mut |place, text| {
            shared.extend(imported(place, text));
        })?;
    }

    let mut compared = 0;
    let mut differ = Vec::new();
    for (name, page) in &shared {
        let Some(on_the_page) = of_the_pages.value(name, page) else {
            continue;
        };
        for file in of_the_server.files_with(name) {
            let is_of_its_own = OF_ITS_OWN.contains(&(name.as_str(), file.as_str()));
            let Some(on_the_server) = of_the_server.value(name, file) else {
                continue;
            };
            compared += 1;
            if on_the_server != on_the_page && !is_of_its_own {
                differ.push(format!(
                    "{name} is {on_the_page} in {page} and {on_the_server} in {file}"
                ));
            }
        }
    }
    assert!(
        compared > 250,
        "only {compared} limits of the pages were found on the server"
    );
    assert!(
        differ.is_empty(),
        "The server and a page keep to different limits. Give the server the page's number, or, \
         when its constant is about something else, a name of its own:\n{}",
        differ.join("\n")
    );
    Ok(())
}

use clack_host::prelude::PluginEntry;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Listing {
    pub(crate) bundle: PathBuf,
    pub(crate) id: String,
    pub(crate) name: String,
}

impl Listing {
    pub(crate) fn describe(&self) -> String {
        format!("{} ({}) in {}", self.name, self.id, self.bundle.display())
    }
}

impl AsRef<Listing> for Listing {
    fn as_ref(&self) -> &Listing {
        self
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Mismatch<'a, T> {
    Nothing,
    Several(Vec<&'a T>),
}

pub(crate) fn choose<'a, T: AsRef<Listing>>(
    query: &str,
    items: &'a [T],
) -> Result<&'a T, Mismatch<'a, T>> {
    let lowered = query.to_lowercase();
    let rules: [&dyn Fn(&Listing) -> bool; 3] = [
        &|listing| listing.id == query,
        &|listing| listing.name.to_lowercase() == lowered,
        &|listing| {
            listing.name.to_lowercase().contains(&lowered)
                || listing.id.to_lowercase().contains(&lowered)
        },
    ];
    for rule in rules {
        let mut matches: Vec<&T> = Vec::new();
        for item in items.iter().filter(|item| rule(item.as_ref())) {
            if !matches.iter().any(|known| known.as_ref() == item.as_ref()) {
                matches.push(item);
            }
        }
        match matches.as_slice() {
            [] => {}
            [only] => return Ok(only),
            _ => return Err(Mismatch::Several(matches)),
        }
    }
    Err(Mismatch::Nothing)
}

pub(crate) struct Installed {
    pub(crate) listing: Listing,
    pub(crate) entry: PluginEntry,
}

impl AsRef<Listing> for Installed {
    fn as_ref(&self) -> &Listing {
        &self.listing
    }
}

pub(crate) struct Catalog {
    pub(crate) roots: Vec<PathBuf>,
    pub(crate) installed: Vec<Installed>,
    pub(crate) unloadable: Vec<PathBuf>,
}

impl Catalog {
    pub(crate) fn scan(roots: Vec<PathBuf>) -> Catalog {
        let mut bundles = Vec::new();
        for root in &roots {
            find_bundles(root, &mut bundles);
        }
        let mut catalog = Catalog {
            roots,
            installed: Vec::new(),
            unloadable: Vec::new(),
        };
        for bundle in bundles {
            let bundle = fs::canonicalize(&bundle).unwrap_or(bundle);
            // Claude: loading a bundle runs its library initializers and clap_entry.init.
            // Every CLAP host has to trust the bundles installed in the standard search paths.
            match unsafe { PluginEntry::load(&bundle) } {
                Ok(entry) => catalog
                    .installed
                    .extend(listings(&bundle, &entry).map(|listing| Installed {
                        listing,
                        entry: entry.clone(),
                    })),
                Err(_) => catalog.unloadable.push(bundle),
            }
        }
        catalog
    }
}

pub(crate) fn search_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::env::var_os("CLAP_PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    roots.retain(|root| !root.as_os_str().is_empty());
    roots.extend(standard_roots());
    roots
}

#[cfg(target_os = "macos")]
fn standard_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::env::var_os("HOME")
        .map(|home| Path::new(&home).join("Library/Audio/Plug-Ins/CLAP"))
        .into_iter()
        .collect();
    roots.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
    roots
}

#[cfg(windows)]
fn standard_roots() -> Vec<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(|local| Path::new(&local).join("Programs\\Common\\CLAP"));
    let common =
        std::env::var_os("COMMONPROGRAMFILES").map(|common| Path::new(&common).join("CLAP"));
    local.into_iter().chain(common).collect()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn standard_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::env::var_os("HOME")
        .map(|home| Path::new(&home).join(".clap"))
        .into_iter()
        .collect();
    roots.push(PathBuf::from("/usr/lib/clap"));
    roots
}

fn find_bundles(directory: &Path, bundles: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("clap"))
        {
            bundles.push(path);
        } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            find_bundles(&path, bundles);
        }
    }
}

fn listings<'a>(bundle: &'a Path, entry: &'a PluginEntry) -> impl Iterator<Item = Listing> + 'a {
    let descriptors = entry
        .get_plugin_factory()
        .into_iter()
        .flat_map(|factory| factory.plugin_descriptors());
    descriptors.filter_map(|descriptor| {
        Some(Listing {
            bundle: bundle.to_path_buf(),
            id: descriptor.id()?.to_string_lossy().into_owned(),
            name: descriptor.name()?.to_string_lossy().into_owned(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(bundle: &str, id: &str, name: &str) -> Listing {
        Listing {
            bundle: PathBuf::from(bundle),
            id: id.to_string(),
            name: name.to_string(),
        }
    }

    fn installed() -> Vec<Listing> {
        vec![
            listing(
                "/user/Voice.clap",
                "se.svartkonst.voice-modulator",
                "Voice Modulator",
            ),
            listing("/user/Pack.clap", "com.example.voice", "Voice"),
            listing("/user/Pack.clap", "com.example.voice-pro", "Voice Pro"),
            listing("/user/Pack.clap", "com.example.reverb", "Reverb"),
            listing("/system/Verb.clap", "com.other.reverb", "Plate Reverb"),
            listing("/user/Odd.clap", "delay", "Echo"),
            listing("/user/Delay.clap", "com.example.delay", "Delay"),
        ]
    }

    #[test]
    fn an_exact_id_wins_over_names_and_parts() {
        let listings = installed();
        assert_eq!(choose("com.example.voice", &listings), Ok(&listings[1]));
        assert_eq!(choose("delay", &listings), Ok(&listings[5]));
    }

    #[test]
    fn an_exact_name_ignores_case_and_wins_over_parts() {
        let listings = installed();
        assert_eq!(choose("voice", &listings), Ok(&listings[1]));
        assert_eq!(choose("REVERB", &listings), Ok(&listings[3]));
        assert_eq!(choose("Delay", &listings), Ok(&listings[6]));
    }

    #[test]
    fn a_unique_part_of_a_name_or_id_matches_case_insensitively() {
        let listings = installed();
        assert_eq!(choose("modul", &listings), Ok(&listings[0]));
        assert_eq!(choose("PLATE", &listings), Ok(&listings[4]));
        assert_eq!(choose("svartKONST", &listings), Ok(&listings[0]));
    }

    #[test]
    fn an_ambiguous_part_lists_every_candidate() {
        let listings = installed();
        assert_eq!(
            choose("verb", &listings),
            Err(Mismatch::Several(vec![&listings[3], &listings[4]]))
        );
    }

    #[test]
    fn a_bundle_reached_through_overlapping_roots_counts_once() {
        let mut listings = installed();
        listings.push(listings[0].clone());
        assert_eq!(choose("modulator", &listings), Ok(&listings[0]));
        assert_eq!(
            choose("se.svartkonst.voice-modulator", &listings),
            Ok(&listings[0])
        );
    }

    #[test]
    fn the_same_plugin_in_two_bundles_is_ambiguous() {
        let mut listings = installed();
        listings.push(listing(
            "/system/Voice.clap",
            "se.svartkonst.voice-modulator",
            "Voice Modulator",
        ));
        let both = Err(Mismatch::Several(vec![&listings[0], &listings[7]]));
        assert_eq!(choose("se.svartkonst.voice-modulator", &listings), both);
        assert_eq!(choose("Voice Modulator", &listings), both);
    }

    #[test]
    fn nothing_matching_is_reported() {
        assert_eq!(choose("chorus", &installed()), Err(Mismatch::Nothing));
        assert_eq!(choose::<Listing>("voice", &[]), Err(Mismatch::Nothing));
    }
}

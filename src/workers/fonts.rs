//! The fonts the settings name, found and read off the UI thread, each on a
//! thread of its own: a name may take a listing of every installed font, and a
//! path may be on a disk that never answers.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossbeam_channel::Sender;
use egui::FontData;
use fontique::{Collection, CollectionOptions, FontStyle, FontWeight, FontWidth};

use crate::state::action::Action;
use crate::state::progress::Work;
use crate::user::settings::Settings;

/// What the settings ask to draw text with.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Wanted {
    pub font: String,
    pub weight: u16,
    pub fallback: String,
}

impl Wanted {
    pub fn of(settings: &Settings) -> Wanted {
        Wanted {
            font: settings.font.trim().to_string(),
            weight: settings.font_weight,
            fallback: settings.font_fallback.trim().to_string(),
        }
    }

    /// Whether this is what the settings ask for, without building anything.
    pub fn is_of(&self, settings: &Settings) -> bool {
        self.font == settings.font.trim() && self.weight == settings.font_weight && self.fallback == settings.font_fallback.trim()
    }

    /// Whether the built-in fonts are all that is asked for.
    pub fn is_none(&self) -> bool {
        self.font.is_empty() && self.fallback.is_empty()
    }
}

/// What was found of it. `None` for a name nothing answers to: the built-in
/// font stays, so the editor is readable enough to fix the typo.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Faces {
    pub font: Option<FontData>,
    pub fallback: Option<FontData>,
}

/// Read what is wanted, answering with `Action::FontRead`.
pub fn read(actions: &Sender<Action>, wanted: Wanted) {
    let actions = actions.clone();
    crate::workers::start("fonts", move || {
        let mut task = Work::new("Reading the font").passing().start(&actions);
        let mut installed = None;
        let mut missing = Vec::new();
        let mut face = |name: &str| {
            if name.is_empty() {
                return None;
            }
            let found = find(name, wanted.weight, crate::user::fonts_dir().as_deref(), &mut || installed.get_or_insert_with(collection).clone());
            if found.is_none() {
                missing.push(name.to_string());
            }
            found
        };
        let faces = Faces { font: face(&wanted.font), fallback: face(&wanted.fallback) };
        if !missing.is_empty() {
            task.fail(format!("no font answers to {}", missing.join(" or ")));
        }
        let _ = actions.send(Action::FontRead { wanted, faces });
    });
}

/// What a file of the user's that holds a font ends in.
const EXTENSIONS: [&str; 3] = ["ttf", "otf", "ttc"];

/// The font files in `folder`, as the settings name them: the file, or its path
/// in there where another before it has the name.
fn files(folder: &Path) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut named: Vec<String> = crate::user::sorted_in(folder, &EXTENSIONS)
        .into_iter()
        .map(|file| match file.path.file_name().map(|name| name.to_string_lossy().into_owned()) {
            Some(name) if seen.insert(name.clone()) => name,
            _ => file.within,
        })
        .collect();
    named.sort_by_cached_key(|name| name.to_lowercase());
    named
}

/// List the user's font files and then every family installed, answering with
/// `Action::FontsListed`.
pub fn list(actions: &Sender<Action>) {
    let actions = actions.clone();
    crate::workers::start("fonts", move || {
        let _task = Work::new("Listing fonts").passing().start(&actions);
        let mut families: Vec<String> = collection().family_names().map(str::to_string).collect();
        families.sort_by_cached_key(|name| name.to_lowercase());
        families.dedup();
        let files = crate::user::fonts_dir().map(|folder| files(&folder)).unwrap_or_default();
        let _ = actions.send(Action::FontsListed(files.into_iter().chain(families).collect()));
    });
}

fn collection() -> Collection {
    Collection::new(CollectionOptions { shared: false, system_fonts: true })
}

/// The face a name means: a file in `folder` or in any folder inside it, a file
/// by its path, or an installed family. A file goes first, being the more particular.
fn find(name: &str, weight: u16, folder: Option<&Path>, installed: &mut dyn FnMut() -> Collection) -> Option<FontData> {
    let file = |name: &str| {
        let is_file = |path: &PathBuf| path.is_file();
        let sorted = |folder: &Path| crate::user::everything_in(folder).into_iter().find(|path| path.file_name().is_some_and(|file| file == name) && path.is_file());
        folder.map(|folder| folder.join(name)).filter(is_file).or_else(|| folder.and_then(sorted)).or_else(|| Some(PathBuf::from(name)).filter(is_file))
    };
    // The whole name first: a file may have a `#` of its own.
    let at = file(name).map(|path| (path, 0)).or_else(|| {
        let (name, number) = name.rsplit_once('#')?;
        Some((file(name)?, number.parse::<u32>().ok()?.checked_sub(1)?))
    });
    if let Some((path, index)) = at {
        return usable(Arc::new(std::fs::read(path).ok()?), index, weight);
    }
    let family = installed().family_by_name(name)?;
    let font = family.match_font(FontWidth::NORMAL, FontStyle::Normal, FontWeight::new(f32::from(weight)), false)?;
    let (bytes, _) = font.load(None)?.into_raw_parts();
    usable(bytes, font.index(), weight)
}

/// The face at `index`, at this weight if it can vary. `None` for what is not
/// a font, which egui would draw every letter of as a box.
fn usable(bytes: Arc<dyn AsRef<[u8]> + Send + Sync>, index: u32, weight: u16) -> Option<FontData> {
    at_weight(FontData::from_blob(bytes, index), weight)
}

/// A font that can vary is drawn at the lightest it has unless it is told.
pub fn at_weight(mut face: FontData, weight: u16) -> Option<FontData> {
    use skrifa::MetadataProvider as _;
    let varies = {
        let font = skrifa::FontRef::from_index(face.bytes(), face.index).ok()?;
        font.charmap().has_map().then_some(())?;
        font.axes().iter().find(|axis| axis.tag() == skrifa::Tag::new(b"wght")).map(|axis| f32::from(weight).clamp(axis.min_value(), axis.max_value()))
    };
    if let Some(weight) = varies {
        face.tweak.coords.push(b"wght", weight);
    }
    Some(face)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn none() -> Collection {
        Collection::new(CollectionOptions { shared: false, system_fonts: false })
    }

    /// Two copies of a font in one file, as a `.ttc` holds them: a header, and
    /// each table directory with its offsets counted from the file's start.
    fn collection_of(font: &[u8]) -> Vec<u8> {
        let mut out = b"ttcf\x00\x01\x00\x00\x00\x00\x00\x02".to_vec();
        let first = 20u32;
        let second = first + font.len() as u32;
        out.extend(first.to_be_bytes());
        out.extend(second.to_be_bytes());
        for base in [first, second] {
            let mut copy = font.to_vec();
            let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
            for table in 0..tables {
                let at = 12 + table * 16 + 8;
                let offset = u32::from_be_bytes(font[at..at + 4].try_into().unwrap()) + base;
                copy[at..at + 4].copy_from_slice(&offset.to_be_bytes());
            }
            out.extend(copy);
        }
        out
    }

    pub fn hack() -> Vec<u8> {
        egui::FontDefinitions::default().font_data["Hack"].bytes().to_vec()
    }

    #[test]
    fn a_name_is_a_file_or_an_installed_family() {
        let folder = crate::testing::temp_path("fonts-by-name");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Mine.ttf"), hack()).unwrap();
        std::fs::write(folder.join("Odd#2"), hack()).unwrap();
        std::fs::write(folder.join("Broken.ttf"), "not a font").unwrap();
        let find = |name: &str| super::find(name, 400, Some(&folder), &mut || {
            let mut fonts = none();
            fonts.register_fonts(fontique::Blob::new(Arc::new(hack())), None);
            fonts
        });
        let path = folder.join("Mine.ttf");
        std::fs::create_dir_all(folder.join("mono/deep")).unwrap();
        std::fs::write(folder.join("mono/deep/Sorted.ttf"), hack()).unwrap();
        for name in ["Sorted.ttf", "mono/deep/Sorted.ttf", "Mine.ttf", path.to_str().unwrap(), "Odd#2", "Mine.ttf#1", "Hack", "hack"] {
            assert_eq!(find(name).unwrap_or_else(|| panic!("{name}")).index, 0, "{name}");
        }
        for name in ["Broken.ttf", "Mine.ttf#2", "Mine.ttf#0", "Mine.ttf#x", "Nobody", "#1", "#"] {
            assert!(find(name).is_none(), "{name}");
        }
    }

    #[test]
    fn the_users_files_are_listed_as_they_are_named() {
        let folder = crate::testing::temp_path("fonts-listed");
        for file in ["b.ttf", "mono/b.ttf", "mono/A.OTF", "README.md"] {
            std::fs::create_dir_all(folder.join(file).parent().unwrap()).unwrap();
            std::fs::write(folder.join(file), hack()).unwrap();
        }
        let listed = files(&folder);
        assert_eq!(listed, ["A.OTF", "b.ttf", "mono/b.ttf"]);
        assert!(listed.iter().all(|name| find(name, 400, Some(&folder), &mut none).is_some()));
    }

    #[test]
    fn a_number_after_a_file_names_one_of_its_faces() {
        let folder = crate::testing::temp_path("fonts-in-one-file");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Two.ttc"), collection_of(&hack())).unwrap();
        let index = |name: &str| super::find(name, 400, Some(&folder), &mut none).map(|face| face.index);
        assert_eq!(index("Two.ttc"), Some(0));
        assert_eq!(index("Two.ttc#1"), Some(0));
        assert_eq!(index("Two.ttc#2"), Some(1));
        assert_eq!(index("Two.ttc#3"), None);
    }

    /// The font with a weight axis added, from 300 to 700.
    pub fn variable(font: &[u8]) -> Vec<u8> {
        const RECORD: usize = 16;
        let mut axis = Vec::new();
        for n in [1u16, 0, 16, 2, 1, 20, 0, 8] {
            axis.extend(n.to_be_bytes());
        }
        axis.extend(b"wght");
        for value in [300i32, 400, 700] {
            axis.extend((value << 16).to_be_bytes());
        }
        axis.extend([0, 0, 1, 0]);

        let tables = u16::from_be_bytes([font[4], font[5]]);
        let (head, body) = font.split_at(12 + tables as usize * RECORD);
        let mut records: Vec<[u8; RECORD]> = head[12..].as_chunks().0.to_vec();
        for record in &mut records {
            let offset = u32::from_be_bytes(record[8..12].try_into().unwrap()) + RECORD as u32;
            record[8..12].copy_from_slice(&offset.to_be_bytes());
        }
        let mut added = [0; RECORD];
        added[..4].copy_from_slice(b"fvar");
        added[8..12].copy_from_slice(&((font.len() + RECORD) as u32).to_be_bytes());
        added[12..].copy_from_slice(&(axis.len() as u32).to_be_bytes());
        records.push(added);
        // Looked up by halves, so in order.
        records.sort();
        let mut out = head[..12].to_vec();
        out[4..6].copy_from_slice(&(tables + 1).to_be_bytes());
        out.extend(records.concat());
        out.extend(body);
        out.extend(axis);
        out
    }

    /// Only a font that can vary is told a weight, and never one past its ends.
    #[test]
    fn a_variable_font_is_drawn_at_the_weight() {
        let coords = |font: Vec<u8>, weight| usable(Arc::new(font), 0, weight).unwrap().tweak.coords;
        for (asked, drawn) in [(400, 400.0), (100, 300.0), (900, 700.0)] {
            assert_eq!(coords(variable(&hack()), asked), egui::epaint::text::VariationCoords::new([(b"wght", drawn)]), "{asked}");
        }
        assert_eq!(coords(hack(), 700), Default::default());
    }

    #[test]
    fn what_is_asked_for_is_compared_as_it_was_built() {
        let mut settings = Settings { font: " Mine.ttf ".into(), ..Settings::default() };
        let wanted = Wanted::of(&settings);
        assert!(wanted.is_of(&settings) && !wanted.is_none());
        settings.font_weight = 700;
        assert!(!wanted.is_of(&settings));
        assert!(Wanted::of(&Settings::default()).is_none());
    }
}

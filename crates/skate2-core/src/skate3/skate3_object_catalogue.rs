//! PC port addition (labelled; read only for the optional "Object Dropper" setting): Skate 3's
//! dropper catalogue, as the names of the props it shares with Skate 2.
//!
//! Skate 2's DMO bank carries no names. Skate 3's `parkassets.big` holds the dropper's catalogue
//! recipe (`data/content/recipe/dynamic/dynamic_db_x946ad45d_000.xml`, the build's export beside
//! the binary `.recipe`): one `<comp n="DMO_<Category>">` per catalogue category, each holding
//! `<mod id=".." n="<code>_DMO_<district>_<Name>">` props whose `<lod arenaid="..">` is the model.
//! Skate 3 reused Skate 2's props, so for those the arena id is Skate 2's DMO model id
//! (`0x00009e7a03e38707`, the wooden pallet, is `ap_DMO_glbl_WoodenPalette`). Confidence: high
//! for the id match (the ids are the shared asset ids), exact for the names (the recipe's own).
//! The display text is made from the recipe name; the localized `DescriptionID` sits hashed in
//! the binary `.recipe` and is not read.
use super::Skate3Data;
use std::collections::HashMap;

/// Skate 3's park asset archive.
const PARK_ASSETS: &str = "data\\content\\parkassets.big";
/// The dynamic (dropper) catalogue's XML export inside it.
const DYNAMIC_RECIPE: &str = "data\\content\\recipe\\dynamic\\dynamic_db_x946ad45d_000.xml";

/// One catalogue prop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogueProp {
    /// The `<comp>` category's display name (`Barriers`).
    pub category: String,
    /// The display name made from the recipe name (`Wooden Palette`).
    pub name: String,
}

/// The catalogue by model (arena) id, and the categories in the recipe's order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectCatalogue {
    pub props: HashMap<u64, CatalogueProp>,
    pub categories: Vec<String>,
}

impl Skate3Data {
    /// Skate 3's dropper catalogue.
    ///
    /// # Errors
    ///
    /// The archive or its recipe cannot be read.
    pub fn object_catalogue(&self) -> Result<ObjectCatalogue, String> {
        let path = self
            .root
            .join(PARK_ASSETS.replace('\\', std::path::MAIN_SEPARATOR_STR));
        let archive = skate2_formats::mount::MountedBig::open(
            skate2_formats::host_path::on_disk(&path),
            false,
        )
        .map_err(|e| format!("{}: {e}", path.display()))?;
        let bytes = archive
            .read_path(DYNAMIC_RECIPE)
            .map_err(|e| format!("{DYNAMIC_RECIPE}: {e}"))?;
        Ok(parse(&String::from_utf8_lossy(&bytes)))
    }
}

/// The value of attribute `name` in the tag text `tag`.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let start = tag.find(&key)? + key.len();
    let len = tag[start..].find('"')?;
    Some(&tag[start..start + len])
}

fn hex(value: &str) -> Option<u64> {
    u64::from_str_radix(value.strip_prefix("0x")?, 16).ok()
}

/// Reads the recipe export: categories, then each prop's arena ids.
#[must_use]
pub fn parse(xml: &str) -> ObjectCatalogue {
    let mut catalogue = ObjectCatalogue::default();
    let mut category = String::new();
    let mut name = None;
    for tag in xml.split('<').skip(1) {
        let tag = tag.split('>').next().unwrap_or_default();
        if tag.starts_with("comp ") {
            if let Some(n) = attribute(tag, "n") {
                category = category_name(n);
                if !catalogue.categories.contains(&category) {
                    catalogue.categories.push(category.clone());
                }
            }
        } else if tag.starts_with("mod ") {
            name = attribute(tag, "n").map(display_name);
        } else if tag.starts_with("/mod") {
            name = None;
        } else if tag.starts_with("lod ")
            && let (Some(id), Some(prop)) = (attribute(tag, "arenaid").and_then(hex), &name)
        {
            catalogue.props.entry(id).or_insert_with(|| CatalogueProp {
                category: category.clone(),
                name: prop.clone(),
            });
        }
    }
    catalogue
}

/// `DMO_Barriers` -> `Barriers`.
fn category_name(comp: &str) -> String {
    let rest = comp
        .strip_prefix("DMO_")
        .or_else(|| comp.strip_prefix("dmo_"))
        .unwrap_or(comp);
    words(rest)
}

/// PC port display text where the split recipe name reads badly (labelled; the recipe's localized
/// `DescriptionID` is not read).
const RENAMES: &[(&str, &str)] = &[
    ("AD Bench", "Ad Bench"),
    ("Card Board Box", "Cardboard Box"),
    ("Dumpster Grunge", "Dumpster"),
    ("PJ Bench", "Projects Bench"),
    ("PJ Bench Kinked", "Kinked Projects Bench"),
    ("Patio Chair Good", "Patio Chair"),
    ("Picnic Table Broken", "Broken Picnic Table"),
    ("Rail Long Hi Lo Kink", "Long Hi-Lo Kink Rail"),
    ("Tin Trash Body", "Tin Trash Can"),
    ("US Mail Box", "US Mailbox"),
    ("Wedge Ramplarge", "Wedge Ramp Large"),
];

/// `ap_DMO_glbl_WoodenPalette` -> `Wooden Palette`: the sort code, the `DMO`/`LW` kind and the
/// district tag go, the rest is split into words; [`RENAMES`] then tidies a few.
fn display_name(recipe: &str) -> String {
    let name = split_name(recipe);
    RENAMES
        .iter()
        .find(|(from, _)| *from == name)
        .map_or(name, |(_, to)| (*to).to_owned())
}

fn split_name(recipe: &str) -> String {
    const TAGS: [&str; 11] = [
        "dmo", "lw", "glbl", "un", "ind", "lnd", "dt", "dwntwn", "soho", "res", "other",
    ];
    let mut parts: Vec<&str> = recipe.split('_').collect();
    if parts
        .first()
        .is_some_and(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_lowercase()))
    {
        parts.remove(0);
    }
    while parts
        .first()
        .is_some_and(|p| TAGS.contains(&p.to_ascii_lowercase().as_str()))
    {
        parts.remove(0);
    }
    let text = parts
        .iter()
        .map(|p| words(p))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        recipe.to_owned()
    } else {
        text
    }
}

/// `safetyBarrierLong` -> `Safety Barrier Long`, `PJBench` -> `PJ Bench`, `Rail02` -> `Rail 02`.
fn words(camel: &str) -> String {
    let chars: Vec<char> = camel.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let previous = i.checked_sub(1).map(|j| chars[j]);
        let next = chars.get(i + 1).copied();
        let boundary = previous.is_some_and(|p| {
            (p.is_ascii_lowercase() && (c.is_ascii_uppercase() || c.is_ascii_digit()))
                || (p.is_ascii_digit() && c.is_ascii_alphabetic())
                || (p.is_ascii_uppercase()
                    && c.is_ascii_uppercase()
                    && next.is_some_and(|n| n.is_ascii_lowercase()))
        });
        if boundary {
            out.push(' ');
        }
        if out.is_empty() || out.ends_with(' ') {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_recipe_names() {
        assert_eq!(display_name("ap_DMO_glbl_WoodenPalette"), "Wooden Palette");
        assert_eq!(
            display_name("am_DMO_Glbl_safetyBarrierLong"),
            "Safety Barrier Long"
        );
        assert_eq!(split_name("aq_DMO_glbl_PJBench"), "PJ Bench");
        assert_eq!(display_name("aq_DMO_glbl_PJBench"), "Projects Bench");
        assert_eq!(
            display_name("ao_DMO_UN_CommuntiySkateParkBench"),
            "Communtiy Skate Park Bench"
        );
        assert_eq!(display_name("mp_LW_glbl_Skateboard"), "Skateboard");
        assert_eq!(display_name("ah_DMO_glbl_Pylon_Drum"), "Pylon Drum");
        assert_eq!(category_name("DMO_Barriers"), "Barriers");
    }

    #[test]
    fn parses_categories_and_arena_ids() {
        let xml = r#"<compositeasset><comp n="DMO_Misc">
            <mod id="0x00009c7703e38703" n="ap_DMO_glbl_WoodenPalette">
            <ud n="cap"><cap.Unlock value="" /></ud>
            <lod idx="0" id="0xf6ba6abda3b3ed38" arenaid="0x00009e7a03e38707"></lod>
            </mod></comp></compositeasset>"#;
        let catalogue = parse(xml);
        assert_eq!(catalogue.categories, ["Misc"]);
        assert_eq!(
            catalogue.props[&0x0000_9e7a_03e3_8707],
            CatalogueProp {
                category: "Misc".into(),
                name: "Wooden Palette".into()
            }
        );
    }
}

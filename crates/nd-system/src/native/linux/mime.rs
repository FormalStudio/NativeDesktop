//! The file names of MIME types, from the shared MIME database of the desktop.

use super::tray::data_dirs;

/// Every pattern with its type, and the other names that types go by.
pub struct Names {
    globs: Vec<(String, String)>,
    aliases: Vec<(String, String)>,
}

impl Names {
    pub fn read() -> Self {
        let mut names = Self { globs: Vec::new(), aliases: Vec::new() };
        for dir in data_dirs() {
            let lines = |name| std::fs::read_to_string(dir.join("mime").join(name)).unwrap_or_default();
            names.add(&lines("globs2"), &lines("aliases"));
        }
        names
    }

    fn add(&mut self, globs: &str, aliases: &str) {
        // `50:image/png:*.png`, with flags after another colon.
        self.globs.extend(globs.lines().filter(|line| !line.starts_with('#')).filter_map(|line| {
            let mut parts = line.split(':').skip(1);
            let (kind, glob) = (parts.next()?, parts.next()?);
            (glob != "__NOGLOBS__").then(|| (kind.to_owned(), glob.to_owned()))
        }));
        self.aliases.extend(aliases.lines().filter_map(|line| {
            let (alias, kind) = line.split_once(' ')?;
            Some((alias.to_owned(), kind.to_owned()))
        }));
    }

    /// The patterns for `kind`, which may end in `/*`. None are known of a type that has none.
    pub fn of(&self, kind: &str) -> impl Iterator<Item = &str> {
        let kind = kind.to_ascii_lowercase();
        let kind = self.aliases.iter().find(|(alias, _)| *alias == kind).map_or(kind, |(_, kind)| kind.clone());
        let family = kind.strip_suffix('*').filter(|family| family.ends_with('/')).map(str::to_owned);
        self.globs
            .iter()
            .filter(move |(of, _)| family.as_ref().map_or(*of == kind, |f| of.starts_with(f)))
            .map(|(_, g)| &**g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_has_the_names_of_its_files() {
        let mut names = Names { globs: Vec::new(), aliases: Vec::new() };
        names.add(
            "# a comment\n50:image/vnd.microsoft.icon:*.ico\n50:text/x-c++src:*.C:cs\n50:image/png:*.png\n0:image/png:__NOGLOBS__\n",
            "image/x-icon image/vnd.microsoft.icon\n",
        );
        let of = |kind| names.of(kind).collect::<Vec<_>>();
        assert_eq!(of("image/vnd.microsoft.icon"), ["*.ico"]);
        assert_eq!(of("image/X-Icon"), ["*.ico"]);
        assert_eq!(of("image/*"), ["*.ico", "*.png"]);
        assert_eq!(of("text/x-c++src"), ["*.C"]);
        assert!(of("image/x-of-nobody").is_empty() && of("text/x-c").is_empty());
    }
}

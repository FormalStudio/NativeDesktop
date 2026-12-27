//! The files a page's file input asks for (`accept`), as a file dialog takes them.

/// What a file dialog shows first. Nothing in it is every file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Accept {
    /// Without the dot.
    pub extensions: Vec<String>,
    /// MIME types, which may end in `/*`.
    pub types: Vec<String>,
}

impl Accept {
    /// From Chromium's list of MIME types and extensions with a dot, and the list of `.a;.b` that goes with it,
    /// each the extensions that it knows for the ones of the page. It names one of several types that it puts
    /// together, so the extensions of the others are only in the second list. A type that it knows no extension
    /// for is in neither, and its files are found under all files, as in Chrome.
    pub fn new(filters: impl IntoIterator<Item = String>, extensions: impl IntoIterator<Item = String>) -> Self {
        let mut accept = Self::default();
        // Only Linux's dialog knows types. Elsewhere a type without extensions would hide its files.
        let knows_types = cfg!(target_os = "linux");
        for filter in filters {
            let filter = filter.trim().to_ascii_lowercase();
            if let Some(extension) = filter.strip_prefix('.') {
                accept.add(extension);
            } else if filter == "*/*" {
                return Self::default();
            } else if filter.contains('/') {
                let known = mime_guess::get_mime_extensions_str(&filter).unwrap_or_default();
                if known.is_empty() && !knows_types {
                    return Self::default();
                }
                known.iter().for_each(|extension| accept.add(extension));
                accept.types.push(filter);
            }
        }
        for extension in extensions.into_iter().flat_map(|all| all.split(';').map(str::to_owned).collect::<Vec<_>>()) {
            accept.add(extension.trim().trim_start_matches('.').to_ascii_lowercase().as_str());
        }
        accept
    }

    fn add(&mut self, extension: &str) {
        if !extension.is_empty() && !self.extensions.iter().any(|e| e == extension) {
            self.extensions.push(extension.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accept(filters: &[&str]) -> Accept {
        Accept::new(filters.iter().map(|f| f.to_string()), [])
    }

    /// Of `text/csv,text/yaml` Chromium says the type of one and the extensions of the other.
    #[test]
    fn no_file_that_chromium_knows_the_extension_of_is_hidden() {
        let both = |filters: &[&str], extensions: &[&str]| {
            Accept::new(filters.iter().map(|f| f.to_string()), extensions.iter().map(|e| e.to_string()))
        };
        let found = both(&["text/yaml", ".txt"], &[".csv;.CSV2", ".txt"]);
        if cfg!(target_os = "linux") {
            assert_eq!(
                (found.extensions, found.types),
                (["txt", "csv", "csv2"].map(String::from).into(), vec!["text/yaml".into()])
            );
        } else {
            assert_eq!(found, Accept::default());
        }
        assert_eq!(both(&["image/png", "*/*"], &[".png", ""]), Accept::default());
        assert_eq!(both(&["application/pdf"], &[".pdf;.fdf"]).extensions, ["pdf", "fdf"]);
    }

    #[test]
    fn types_and_extensions_are_both_found() {
        let found = accept(&[".PNG", "application/pdf", ".png", ".tar.gz", "", ".", "nonsense"]);
        assert_eq!(found.extensions, ["png", "pdf", "tar.gz"]);
        assert_eq!(found.types, ["application/pdf"]);
    }

    #[test]
    fn a_family_of_types_has_the_extensions_of_all() {
        let found = accept(&["image/*"]);
        assert_eq!(found.types, ["image/*"]);
        for extension in ["png", "jpg", "jpeg", "webp", "svg"] {
            assert!(found.extensions.iter().any(|e| e == extension), "{extension}");
        }
        assert!(!found.extensions.iter().any(|e| e == "txt"));
    }

    #[test]
    fn a_page_that_takes_every_file_has_no_filter() {
        assert_eq!(accept(&[]), Accept::default());
        assert_eq!(accept(&["image/png", "*/*"]), Accept::default());
    }

    #[test]
    fn no_file_of_a_type_without_extensions_is_hidden() {
        let found = accept(&[".txt", "application/x-of-nobody"]);
        if cfg!(target_os = "linux") {
            assert_eq!((found.extensions, found.types), (vec!["txt".into()], vec!["application/x-of-nobody".into()]));
        } else {
            assert_eq!(found, Accept::default());
        }
    }
}

//! Tier 2: the standard menu bar in the language an app translates nd's texts into.

mod harness;

fn main() {
    #[cfg(target_os = "macos")]
    harness::main("translation::the_menu_bar", mac::the_menu_bar);
}

#[cfg(target_os = "macos")]
mod mac {
    use nd_backend_appkit::objc2::MainThreadMarker;
    use nd_backend_appkit::objc2_app_kit::NSMenu;
    use nd_components::{Menu, MenuItem, MenuRole};

    fn dutch(text: &'static str) -> &'static str {
        match text {
            "File" => "Archief",
            "Edit" => "Wijzig",
            "Window" => "Venster",
            "Close" => "Sluit",
            "Copy" => "Kopieer",
            "Quit {app}" => "Stop {app}",
            _ => text,
        }
    }

    fn titles(menu: &NSMenu) -> Vec<String> {
        menu.itemArray().iter().map(|i| i.title().to_string()).collect()
    }

    pub fn the_menu_bar() {
        nd_core::texts::translate_with(dutch);
        let mtm = MainThreadMarker::new().expect("main thread");
        let bar = nd_backend_appkit::menu_bar(mtm, Vec::new(), &[]);
        assert_eq!(titles(&bar)[1..], ["Archief", "Wijzig", "Venster"]);
        let menu = |i| titles(&bar.itemAtIndex(i).and_then(|i| i.submenu()).expect("a menu"));
        assert!(menu(0).last().is_some_and(|quit| quit.starts_with("Stop ")), "{:?}", menu(0));
        assert_eq!(menu(1), ["Sluit"]);
        assert!(menu(2).contains(&"Kopieer".to_owned()), "{:?}", menu(2));

        // The app's own menus, titled in the language of the interface, are the standard ones.
        let own = |title| Menu::new(title).items([MenuItem::role(MenuRole::Copy)]);
        for (file, edit) in [("Archief", "Wijzig"), ("File", "Edit")] {
            let bar = nd_backend_appkit::menu_bar(mtm, vec![own(file), own(edit)], &[]);
            assert_eq!(titles(&bar)[1..], [file, edit, "Venster"]);
        }
        std::process::exit(0);
    }
}

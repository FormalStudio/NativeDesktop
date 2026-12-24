//! What reads files for this crate's tests, as an app's own executable does for the app.

fn main() {
    nd_components::media::serve_pictures();
    nd_preview::serve();
    nd_helper::enter();
}

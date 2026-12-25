//! What reads files for this crate's tests, as an app's own executable does for the app.

fn main() {
    nd_components::set_system_decoder(|bytes, most| {
        let nd_system::DecodedImage { width, height, rgba, icc } = nd_system::decode_image(bytes, most)?;
        Ok(nd_components::SystemImage { width, height, rgba, icc })
    });
    nd_components::media::serve_pictures();
    nd_preview::serve();
    nd_helper::enter();
}

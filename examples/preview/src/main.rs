fn main() -> nd::Result<()> {
    preview::app().run(|cx| {
        preview::open(cx);
    })
}

fn main() -> nd::Result<()> {
    mobile::app().run(|cx| {
        mobile::open(cx);
    })
}

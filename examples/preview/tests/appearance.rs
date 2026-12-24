fn main() {
    nd::audit::Audit::new("preview", preview::app).window("files", |cx| preview::open(cx).id()).run()
}

// Never format fields of records carrying credentials or private user content.
macro_rules! redacted_debug {
    ($($ty:ident),+ $(,)?) => {$(
        impl std::fmt::Debug for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($ty), "(***)"))
            }
        }
    )+};
}

mod app;
mod config;
mod model;
mod services;
mod ui;

fn main() -> gtk::glib::ExitCode {
    app::run()
}

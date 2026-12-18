//! Small libsecret boundary. The attribute identifies the item, never its contents.
use std::ffi::{CStr, CString, c_char, c_void};
use std::{io, ptr};

#[link(name = "secret-1")]
unsafe extern "C" {
    fn secret_schema_new(name: *const c_char, flags: i32, ...) -> *mut c_void;
    fn secret_schema_unref(schema: *mut c_void);
    fn secret_password_lookup_sync(
        schema: *mut c_void,
        cancel: *mut c_void,
        error: *mut *mut gtk::glib::ffi::GError,
        ...
    ) -> *mut c_char;
    fn secret_password_store_sync(
        schema: *mut c_void,
        collection: *const c_char,
        label: *const c_char,
        password: *const c_char,
        cancel: *mut c_void,
        error: *mut *mut gtk::glib::ffi::GError,
        ...
    ) -> i32;
    fn secret_password_free(value: *mut c_char);
}

pub fn get(name: &str) -> io::Result<Option<String>> {
    access(name, None)
}
pub fn put(name: &str, value: &str) -> io::Result<()> {
    access(name, Some(value)).map(drop)
}

fn access(name: &str, value: Option<&str>) -> io::Result<Option<String>> {
    let name = CString::new(name)?;
    let value = value.map(CString::new).transpose()?;
    let mut error = ptr::null_mut();
    let end = ptr::null::<c_char>();
    let failure = || io::Error::other("Хранилище секретов недоступно");
    // SAFETY: attributes are NUL-terminated pairs of the declared string type (0).
    // All inputs live through the synchronous calls. libsecret owns the returned
    // allocations until released with the corresponding library functions below.
    unsafe {
        let attr = c"item".as_ptr();
        let schema = secret_schema_new(c"org.example.RustGram".as_ptr(), 0, attr, 0i32, end);
        if schema.is_null() {
            return Err(failure());
        }
        let result = if let Some(value) = value {
            let ok = secret_password_store_sync(
                schema,
                end,
                c"Gnomegram".as_ptr(),
                value.as_ptr(),
                ptr::null_mut(),
                &mut error,
                attr,
                name.as_ptr(),
                end,
            );
            if ok == 0 { Err(failure()) } else { Ok(None) }
        } else {
            let p = secret_password_lookup_sync(
                schema,
                ptr::null_mut(),
                &mut error,
                attr,
                name.as_ptr(),
                end,
            );
            if p.is_null() {
                Ok(None)
            } else {
                let text = CStr::from_ptr(p)
                    .to_str()
                    .map(str::to_owned)
                    .map_err(|_| failure());
                secret_password_free(p);
                text.map(Some)
            }
        };
        secret_schema_unref(schema);
        if !error.is_null() {
            gtk::glib::ffi::g_error_free(error);
            return Err(failure());
        }
        result
    }
}

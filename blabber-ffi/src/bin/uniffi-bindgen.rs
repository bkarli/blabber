// Standalone binary used to generate the Swift bindings from the compiled
// library, e.g.:
//   cargo run -p blabber-ffi --bin uniffi-bindgen -- \
//       generate --library <path-to-libblabber_ffi.dylib> \
//       --language swift --out-dir <dir>
fn main() {
    uniffi::uniffi_bindgen_main()
}

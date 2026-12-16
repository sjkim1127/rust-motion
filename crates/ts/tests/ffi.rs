//! The C ABI used by the Node.js / Bun bindings: pointer handling and ownership.
//!
//! These tests also run under Miri (`extended.yml`), which checks the `CStr`/`CString`
//! conversions and that every returned string is freed exactly once.

use std::ffi::{CStr, CString};
use std::ptr;

use rust_motion_ts::{rust_motion_ts_dispatch, rust_motion_ts_free};

/// Calls the FFI entry point like the JS bindings do and returns the response as a `String`.
fn dispatch(json: &str) -> Option<String> {
    let input = CString::new(json).unwrap();
    // SAFETY: `input` is a valid NUL-terminated string that outlives the call.
    let output = unsafe { rust_motion_ts_dispatch(input.as_ptr()) };
    if output.is_null() {
        return None;
    }
    // SAFETY: a non-null result is a NUL-terminated string allocated by the dispatcher, which
    // stays valid until it is passed to `rust_motion_ts_free`.
    let text = unsafe { CStr::from_ptr(output) }
        .to_str()
        .unwrap()
        .to_owned();
    // SAFETY: `output` came from `rust_motion_ts_dispatch` and is freed exactly once.
    unsafe { rust_motion_ts_free(output) };
    Some(text)
}

#[test]
fn dispatch_returns_a_response_that_the_caller_frees() {
    let response = dispatch(
        r#"{"command":"interpolate","params":{"input":15.0,"input_range":[0,30],"output_range":[0,1]}}"#,
    )
    .expect("a valid command returns a response");
    let value: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert_eq!(
        value["success"],
        serde_json::Value::Bool(true),
        "{response}"
    );
    assert_eq!(value["data"], serde_json::json!(0.5), "{response}");
}

#[test]
fn malformed_json_still_returns_an_error_response() {
    let response = dispatch("{not json").expect("errors are reported as JSON, not as null");
    let value: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert_eq!(
        value["success"],
        serde_json::Value::Bool(false),
        "{response}"
    );
}

#[test]
fn null_input_returns_null_and_freeing_null_is_a_no_op() {
    // SAFETY: null is explicitly allowed for both functions.
    unsafe {
        assert!(rust_motion_ts_dispatch(ptr::null()).is_null());
        rust_motion_ts_free(ptr::null_mut());
    }
}

#[test]
fn invalid_utf8_returns_null() {
    let input = CString::new(vec![b'{', 0xff, 0xfe, b'}']).unwrap();
    // SAFETY: `input` is a valid NUL-terminated byte string; it is just not UTF-8.
    let output = unsafe { rust_motion_ts_dispatch(input.as_ptr()) };
    assert!(output.is_null());
}

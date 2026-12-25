# Pre-generated ABI test fixtures

These `.wasm` modules are used by `crates/plugins/tests/abi.rs` and
`crates/plugins/examples/bench_invert.rs` so the workspace test build does not
have to compile `wat`, `wast`, `wasm-encoder`, or a duplicate `wasmparser`.

All modules were compiled from WAT with `wasm-tools parse <input.wat> -o <name>.wasm`
(equivalent to `wat2wasm`). Each ABI module shares the template:

```wat
(module
  ;; optional extra items
  (memory (export "memory") 1)
  (data (i32.const 16) "<manifest>")
  (func (export "pc_abi_version") (result i32) (i32.const <version>))
  (func (export "pc_manifest") (result i64)
    (i64.or (i64.shl (i64.const <manifest_len>) (i64.const 32)) (i64.const 16)))
  (func (export "pc_alloc") (param $n i32) (result i32) (local $old i32)
    (local.set $old (memory.grow (i32.shr_u (i32.add (local.get $n) (i32.const 65535)) (i32.const 16))))
    (if (result i32) (i32.eq (local.get $old) (i32.const -1))
      (then (i32.const 0)) (else (i32.mul (local.get $old) (i32.const 65536)))))
  (func (export "pc_filter") (param $buf i32) (param $len i32) (param $w i32) (param $h i32)
    (param $ch i32) (param $fmt i32) (param $pp i32) (param $pl i32) (result i32)
    <filter_body>)
)
```

- `params_fill.wasm`: manifest `{"id":"test.params","name":"P","kind":"filter","params":{"amount":{"type":"number","min":0,"max":10,"default":5}}}`, fills buffer with `params_len / 1000.0`.
- `nan_fill.wasm`: default manifest, fills buffer with `f32::NAN`.
- `infinite_loop.wasm`: `(loop $l (br $l)) (i32.const 0)`.
- `memory_grow_trap.wasm`: grows 512 pages in a loop until `-1`, then `unreachable`.
- `memory_grow_forever.wasm`: grows 1 page in an infinite loop.
- `oob_write.wasm`: `(i32.store (i32.const -4) (i32.const 0)) (i32.const 0)`.
- `trap.wasm`: `unreachable`.
- `div_by_zero.wasm`: `(i32.div_u (i32.const 1) (local.get $ch)) (drop) (i32.div_u (i32.const 1) (i32.const 0))`.
- `deep_recursion.wasm`: extra `(func $r (call $r))`, filter `(call $r) (i32.const 0)`.
- `error_code.wasm`: `(i32.const 7)`.
- `wrong_abi_version.wasm`: `pc_abi_version` returns `2`.
- `bad_manifest.wasm`: manifest `"not json"`.
- `bad_manifest_id.wasm`: manifest `{"id":"a b","name":"x","kind":"filter"}`.
- `bad_manifest_kind.wasm`: manifest `{"id":"a","name":"x","kind":"panel"}`.
- `start_loops.wasm`: extra `(func $spin (loop $l (br $l))) (start $spin)`.
- `wasi_import.wasm`: extra `(import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))`.
- `huge_memory.wasm`: `(module (memory (export "memory") 60000))`.
- `no_filter.wasm`: exports `memory`, `pc_abi_version`, `pc_manifest` only.
- `bad_manifest_ptr.wasm`: `pc_manifest` returns `0x00000064ffffff00`.
- `bogus_alloc.wasm`: `pc_alloc` returns `-16`.
- `band_error_code_7.wasm`: returns `7` if first `f32 > 0.5`, else infinite loop.
- `band_trap.wasm`: `unreachable` if first `f32 > 0.5`, else infinite loop.
- `registry_ok.wasm`: manifest `{"id":"test.registry","name":"R","kind":"filter"}`, returns `0`.
- `noop.wasm`: manifest `{"id":"n","name":"n","kind":"filter"}`, returns `0`.

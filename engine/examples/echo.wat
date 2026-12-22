(module
 (memory (export "memory") 18 18)
 (func (export "alloc") (param i32) (result i32) i32.const 4096)
 (func (export "process") (param i32 i32) (result i64)
   local.get 0 i64.extend_i32_u i64.const 32 i64.shl local.get 1 i64.extend_i32_u i64.or))

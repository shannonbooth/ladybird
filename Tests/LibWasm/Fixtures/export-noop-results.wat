(module
  (import "env" "results" (func $results (result i64 f32 f64 externref)))

  (func (export "run") (result i64 f32 f64 externref)
    call $results))

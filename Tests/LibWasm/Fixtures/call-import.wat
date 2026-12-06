(module
  (import "env" "f" (func $f))

  (func (export "run")
    call $f))

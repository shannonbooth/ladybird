/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::resolve::{Model, Module};
use crate::syntax::MemberKind;
use std::cell::RefCell;

#[test]
fn fixture_matches_the_generator() {
    let modules = [Module::fixture(
        "DOM/A.idl",
        "interface A {
            undefined f(long prefix, sequence<long> values);
            undefined f(long prefix, DOMString value);
        };",
    )
    .unwrap()];
    let model = Model::resolve(&modules).unwrap();
    let overload = |index: usize, call| {
        let MemberKind::Operation { arguments, .. } = &model.interfaces["A"].members[index].member.kind else {
            panic!("expected operation")
        };
        Overload {
            parameters: arguments,
            call,
        }
    };
    let f = [
        overload(0, rust!("Ok(idl_prefix + idl_values.iter().sum::<i32>())")),
        overload(1, rust!("Ok(idl_prefix + idl_value.len() as i32)")),
    ];
    let s = crate::overloads::resolve_overloads(&model, f.iter().map(|overload| overload.parameters)).unwrap();
    let output = overload_resolution_algorithm(&TypeMapper::new(&model), &f, "f", &s).unwrap();
    assert_eq!(
        output.as_str(),
        include_str!("../../../tests/fixtures/overload_iterator.rs.in")
    );
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Error {
    Getter,
    Conversion,
    Arity,
}

enum ErrorType {
    OverloadResolutionFailed,
}

enum ErrorKind {
    TypeError,
}

#[derive(Clone, Copy)]
enum Value {
    Number(i32),
    Object,
}

impl Value {
    fn is_object(self) -> bool {
        matches!(self, Self::Object)
    }
}

struct Vm {
    args: [Value; 2],
    getter: Result<Option<i32>, Error>,
    trace: RefCell<Vec<&'static str>>,
}

impl Vm {
    fn argument_count(&self) -> usize {
        self.args.len()
    }

    fn argument(&self, index: usize) -> Value {
        self.args[index]
    }

    fn throw_completion(&self, _: ErrorKind, _: ErrorType, _: &[()]) -> Result<i32, Error> {
        Err(Error::Arity)
    }
}

mod conversions {
    use super::*;

    pub fn to_long(vm: &Vm, v: Value) -> Result<i32, Error> {
        vm.trace.borrow_mut().push("number");
        let Value::Number(number) = v else {
            return Err(Error::Conversion);
        };
        Ok(number)
    }

    pub fn to_dom_string(vm: &Vm, v: Value) -> Result<&'static str, Error> {
        vm.trace.borrow_mut().push("string");
        if !v.is_object() {
            return Err(Error::Conversion);
        }
        Ok("fallback")
    }

    pub fn iterator_method(vm: &Vm, _: Value) -> Result<Option<i32>, Error> {
        vm.trace.borrow_mut().push("getter");
        vm.getter
    }

    pub fn sequence_from_iterable(
        vm: &Vm,
        _: Value,
        method: i32,
        mut sequence: Vec<i32>,
        convert: impl Fn(Value) -> Result<i32, Error>,
    ) -> Result<Vec<i32>, Error> {
        vm.trace.borrow_mut().push("iterate");
        sequence.push(convert(Value::Number(method))?);
        Ok(sequence)
    }
}

fn run(vm: &Vm) -> Result<i32, Error> {
    include!("../../../tests/fixtures/overload_iterator.rs.in")
}

#[test]
fn iterator_lookup_runs_once_and_preserves_abrupt_completion() {
    for (getter, result, trace) in [
        (Ok(Some(7)), Ok(8), vec!["number", "getter", "iterate", "number"]),
        (Ok(None), Ok(9), vec!["number", "getter", "string"]),
        (Err(Error::Getter), Err(Error::Getter), vec!["number", "getter"]),
    ] {
        let vm = Vm {
            args: [Value::Number(1), Value::Object],
            getter,
            trace: RefCell::default(),
        };
        assert_eq!(run(&vm), result);
        assert_eq!(vm.trace.into_inner(), trace);
    }
}

#[test]
fn throwing_prefix_skips_iterator_lookup() {
    let vm = Vm {
        args: [Value::Object, Value::Object],
        getter: Err(Error::Getter),
        trace: RefCell::default(),
    };
    assert_eq!(run(&vm), Err(Error::Conversion));
    assert_eq!(vm.trace.into_inner(), ["number"]);
}

// Only generators with the builtin next method are stepped through the stub,
// and only code that stepped a generator checks for them.

function* numbers(count) {
    for (let i = 0; i < count; ++i) yield i;
}
function sum(iterable) {
    let total = 0;
    for (const value of iterable) total += value;
    return total;
}
function sumWithoutGenerators(iterable) {
    let total = 0;
    for (const value of iterable) total += value;
    return total;
}
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum(numbers(3));
jit.compile(sum);
if (sum(numbers(4)) !== 6) throw new Error("wrong sum");
if (sum(new Set([1, 2])) !== 3) throw new Error("wrong sum");

jit.prepare(sumWithoutGenerators);
for (let i = 0; i < 10; ++i) sumWithoutGenerators(new Set([1, 2]));
jit.compile(sumWithoutGenerators);
if (sumWithoutGenerators(numbers(4)) !== 6) throw new Error("wrong sum");

// CHECK-FUNCTION: sum
// CHECK-PASS: graph building
// CHECK: BranchArrayIterator
// CHECK: BranchGeneratorObject ({{v\d+}}) -> [[GENERATOR:b\d+]], [[OTHER:b\d+]]
// CHECK: [[GENERATOR]] <-
// CHECK: StepGenerator IteratorNextUnpack
// CHECK: CallSlowPath IteratorNextUnpack

// CHECK-FUNCTION: sumWithoutGenerators
// CHECK-PASS: graph building
// CHECK-NOT: BranchGeneratorObject
// CHECK-NOT: StepGenerator
// CHECK: CallSlowPath IteratorNextUnpack

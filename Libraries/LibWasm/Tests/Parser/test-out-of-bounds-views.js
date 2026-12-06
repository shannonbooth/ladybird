function outOfBoundsView() {
    const buffer = new ArrayBuffer(16, { maxByteLength: 16 });
    const view = new Uint8Array(buffer, 8);
    buffer.resize(4);
    return view;
}

test("an out-of-bounds view has no bytes to parse", () => {
    expect(() => parseWebAssemblyModule(outOfBoundsView())).toThrow(SyntaxError);
    expect(() => validateWebAssemblyModule(outOfBoundsView())).toThrow(SyntaxError);
});

test("an out-of-bounds view compares equal to an empty one", () => {
    expect(compareTypedArrays(outOfBoundsView(), new Uint8Array())).toBeTrue();
    expect(compareTypedArrays(outOfBoundsView(), new Uint8Array([0]))).toBeFalse();
});

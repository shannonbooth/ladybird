// prettier-ignore
const binary = new Uint8Array([
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f, 0x03,
    0x02, 0x01, 0x00, 0x07, 0x05, 0x01, 0x01, 0x66, 0x00, 0x00, 0x0a, 0x06, 0x01, 0x04, 0x00, 0x41,
    0x2a, 0x0b,
]);

test("invoke takes only the functions getExport() gave", () => {
    const module = parseWebAssemblyModule(binary);
    const f = module.getExport("f");
    expect(module.invoke(f)).toBe(42);
    expect(() => module.invoke(12345678)).toThrowWithMessage(TypeError, "Not a function that the tests were given");
    expect(() => module.invoke(f + 0.5)).toThrowWithMessage(TypeError, "Not a function that the tests were given");
});

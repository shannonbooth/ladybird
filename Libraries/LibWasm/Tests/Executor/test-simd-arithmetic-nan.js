test("an arithmetic NaN lane has its quiet bit set", () => {
    const arithmetic32 = ["nan:arithmetic", "nan:arithmetic", "nan:arithmetic", "nan:arithmetic"];
    expect(testSIMDVector(arithmetic32, new Uint32Array([0x7fc00000, 0xffc00001, 0x7fffffff, 0x7fc00000]))).toBeTrue();
    expect(testSIMDVector(arithmetic32, new Uint32Array([0x7fc00000, 0x7f800001, 0x7fc00000, 0x7fc00000]))).toBeFalse();

    const arithmetic64 = ["nan:arithmetic", "nan:arithmetic"];
    expect(testSIMDVector(arithmetic64, new BigUint64Array([0x7ff8000000000000n, 0xfff8000000000001n]))).toBeTrue();
    expect(testSIMDVector(arithmetic64, new BigUint64Array([0x7ff8000000000000n, 0x7ff0000000000001n]))).toBeFalse();
});

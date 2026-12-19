// A GetByValue that cycles through more (shape, key) pairs than its own property lookup cache can learn gives up on
// it, and looks its string keys up in the VM's keyed property lookup cache. These tests use such sites, and then change
// the properties they find there.

const keys = [];
for (let i = 0; i < 1500; ++i) keys.push(`key${i}`);

function makeObject() {
    const object = {};
    for (let i = 0; i < keys.length; ++i) object[keys[i]] = i;
    return object;
}

function get(object, key) {
    return object[key];
}

describe("GetByValue through the VM's keyed property lookup cache", () => {
    test("own data properties under many keys", () => {
        const object = makeObject();
        for (let round = 0; round < 4; ++round) {
            for (let i = 0; i < keys.length; ++i) expect(get(object, keys[i])).toBe(i);
        }
        expect(get(object, "missing")).toBeUndefined();
    });

    test("changed, deleted and accessor properties", () => {
        const object = makeObject();
        for (let round = 0; round < 2; ++round) {
            for (let i = 0; i < keys.length; ++i) expect(get(object, keys[i])).toBe(i);
        }
        object.key3 = "three";
        expect(get(object, "key3")).toBe("three");
        delete object.key5;
        expect(get(object, "key5")).toBeUndefined();
        Object.defineProperty(object, "key7", {
            get() {
                return "seven";
            },
        });
        expect(get(object, "key7")).toBe("seven");
        for (let i = 8; i < keys.length; ++i) expect(get(object, keys[i])).toBe(i);
    });

    test("other objects with the same keys", () => {
        const objects = [makeObject(), makeObject(), Object.assign(Object.create({ inherited: 1 }), makeObject())];
        for (let round = 0; round < 2; ++round) {
            for (const object of objects) {
                for (let i = 0; i < keys.length; ++i) expect(get(object, keys[i])).toBe(i);
                expect(get(object, "inherited")).toBe(object === objects[2] ? 1 : undefined);
            }
        }
    });

    test("keys made at run time", () => {
        const object = makeObject();
        for (let round = 0; round < 2; ++round) {
            for (let i = 0; i < keys.length; ++i) expect(get(object, "key" + i)).toBe(i);
        }
    });
});

describe("GetByValue of many symbols at one site", () => {
    const symbols = [];
    for (let i = 0; i < 1500; ++i) symbols.push(Symbol("same description"));

    function makeSymbolObject() {
        const object = {};
        for (let i = 0; i < symbols.length; ++i) object[symbols[i]] = i;
        return object;
    }

    function getSymbol(object, symbol) {
        return object[symbol];
    }

    test("own, missing, changed and deleted properties", () => {
        const object = makeSymbolObject();
        for (let round = 0; round < 3; ++round) {
            for (let i = 0; i < symbols.length; ++i) expect(getSymbol(object, symbols[i])).toBe(i);
        }
        const missing = Symbol();
        expect(getSymbol(object, missing)).toBeUndefined();
        object[missing] = "added";
        expect(getSymbol(object, missing)).toBe("added");
        object[symbols[3]] = "three";
        expect(getSymbol(object, symbols[3])).toBe("three");
        delete object[symbols[5]];
        expect(getSymbol(object, symbols[5])).toBeUndefined();
    });

    test("one symbol on many shapes", () => {
        const symbol = symbols[0];
        const prototype = { [symbol]: "inherited" };
        const objects = [];
        for (let i = 0; i < 64; ++i) {
            const object = i % 3 === 0 ? Object.create(prototype) : {};
            object["shape" + i] = i;
            if (i % 3 === 1) object[symbol] = i;
            objects.push(object);
        }
        const expected = i => [prototype[symbol], i, undefined][i % 3];
        for (let round = 0; round < 40; ++round) {
            for (let i = 0; i < objects.length; ++i) expect(getSymbol(objects[i], symbol)).toBe(expected(i));
        }
        prototype[symbol] = "changed";
        for (let i = 0; i < objects.length; ++i) expect(getSymbol(objects[i], symbol)).toBe(expected(i));
        delete prototype[symbol];
        for (let i = 0; i < objects.length; ++i) expect(getSymbol(objects[i], symbol)).toBe(expected(i));
    });

    test("getters are called with each receiver", () => {
        const object = makeSymbolObject();
        const symbol = Symbol();
        const prototype = {
            get [symbol]() {
                return this.name;
            },
        };
        const receivers = ["first", "second"].map(name => Object.assign(Object.create(prototype), { name }));
        for (let i = 0; i < symbols.length; ++i) {
            expect(getSymbol(object, symbols[i])).toBe(i);
            expect(getSymbol(receivers[i % 2], symbol)).toBe(receivers[i % 2].name);
        }
    });

    test("proxies at a site that also reads ordinary objects", () => {
        const symbol = Symbol();
        const target = {};
        const trapless = new Proxy(target, {});
        const trapped = new Proxy(target, { get: (_, key) => key });
        const ordinary = [{}, Object.create(null), { [symbol]: "own" }, () => {}];
        for (let i = 0; i < 400; ++i) {
            for (const object of ordinary)
                expect(getSymbol(object, symbol)).toBe(object === ordinary[2] ? "own" : undefined);
            target[symbol] = i;
            expect(getSymbol(trapless, symbol)).toBe(i);
            expect(getSymbol(trapped, symbol)).toBe(symbol);
            expect(getSymbol(Object.create(trapped), symbol)).toBe(symbol);
            delete target[symbol];
            expect(getSymbol(trapless, symbol)).toBeUndefined();
        }
    });

    test("Reflect.get and super", () => {
        const symbol = Symbol();
        const getter = Symbol();
        class Base {
            get [getter]() {
                return this.name;
            }
        }
        Base.prototype[symbol] = "inherited";
        class Derived extends Base {
            constructor(name) {
                super();
                this.name = name;
            }
            read(key) {
                return super[key];
            }
        }
        const receivers = [new Derived("first"), new Derived("second")];
        const checkAll = expected => {
            for (const receiver of receivers) {
                expect(Reflect.get(receiver, symbol)).toBe(expected);
                expect(receiver.read(symbol)).toBe(expected);
                expect(Reflect.get(receiver, getter)).toBe(receiver.name);
                expect(Reflect.get(Base.prototype, getter, receiver)).toBe(receiver.name);
                expect(receiver.read(getter)).toBe(receiver.name);
            }
        };
        for (let i = 0; i < 10; ++i) checkAll("inherited");
        Base.prototype[symbol] = "changed";
        for (let i = 0; i < 10; ++i) checkAll("changed");
        delete Base.prototype[symbol];
        for (let i = 0; i < 10; ++i) checkAll(undefined);
    });

    test("symbols made after others were collected", () => {
        const object = {};
        for (let round = 0; round < 3; ++round) {
            for (let i = 0; i < 1500; ++i) expect(getSymbol(object, Symbol())).toBeUndefined();
            gc();
            for (let i = 0; i < 200; ++i) {
                const symbol = Symbol();
                const holder = { [symbol]: i };
                expect(getSymbol(object, symbol)).toBeUndefined();
                expect(getSymbol(holder, symbol)).toBe(i);
            }
        }
    });
});

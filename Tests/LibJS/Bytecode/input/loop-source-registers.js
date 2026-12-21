function forOf(rows) {
    for (const row of rows) {
        for (const cell of row) {
            console.log(cell);
        }
    }
}

function forIn(object) {
    for (const key in object) {
        for (const inner in object[key]) {
            console.log(key, inner);
        }
    }
}

async function forAwait(rows) {
    for await (const row of rows) {
        for await (const cell of row) {
            console.log(cell);
        }
    }
}

forOf([]);
forIn({});
forAwait([]);

function constantSources() {
    for (const c of "abc") {
        break;
    }
    for (const key in "abc") {
        break;
    }
}

constantSources();

const parameters = Array.from({ length: 256 }, (_, i) => "arg" + i);
const wideSource = new Function(...parameters, "for (const key in arg255) return key;");
console.log(wideSource(...Array(255), { x: 1 }));

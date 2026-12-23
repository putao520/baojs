// @trace REQ-BAOJS-014
// GC soak carrier for baojs-harness --soak. Exercises object, array and
// function allocation so each round generates fresh garbage that the collector
// must reclaim before the next round. Only P1-safe syntax is used: var,
// function declarations, while, if, arithmetic, property access. No arrow
// functions, classes, template literals or other unsupported surfaces.
// All transient allocation happens inside exercise_gc so nothing accumulates
// across the repeated runs in a single realm.

var ROUNDS = 50;
var ARRAY_LEN = 200;

function make_object(seed) {
    var o = { id: 0, name: "", payload: [] };
    o.id = seed;
    o.name = "obj-" + seed;
    o.payload[0] = seed;
    o.payload[1] = seed + 1;
    o.payload[2] = seed + 2;
    return o;
}

function accumulate(arr) {
    var sum = 0;
    var i = 0;
    while (i < arr.length) {
        sum = sum + arr[i];
        i = i + 1;
    }
    return sum;
}

function exercise_gc() {
    var objects = [];
    var i = 0;
    while (i < ROUNDS) {
        objects[i] = make_object(i);
        i = i + 1;
    }

    var numbers = [];
    i = 0;
    while (i < ARRAY_LEN) {
        numbers[i] = i * 7 + 3;
        i = i + 1;
    }
    var total = accumulate(numbers);

    var mixed = { count: 0, sum: 0, scratch: [] };
    mixed.count = objects.length;
    mixed.sum = total;
    mixed.scratch = [];
    i = 0;
    while (i < 30) {
        mixed.scratch[i] = make_object(i);
        i = i + 1;
    }

    // Let everything above fall out of scope on return so gc_collect has real
    // work to do between soak rounds.
    return mixed.count + mixed.sum;
}

exercise_gc();
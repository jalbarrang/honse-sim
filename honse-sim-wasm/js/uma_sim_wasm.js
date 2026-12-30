// Loads the engine and moves values in and out of it. WebAssembly cannot load itself or read a
// JavaScript object, so this part cannot be Blood. It holds no race logic: every function below
// sends its arguments to `honse_call` and returns the answer. `honse-sim-wire/blood/value.blood` has the other half
// of the format.

const TAG = {
    undefined: 0, null: 1, false: 2, true: 3, number: 4, bigint: 5, text: 6,
    list: 7, object: 8, bytes: 9, f64Series: 10, f32Series: 11, i32Series: 12,
};

const toUtf8 = new TextEncoder();
const fromUtf8 = new TextDecoder();

class Writer {
    #bytes = new Uint8Array(4096);
    #view = new DataView(this.#bytes.buffer);
    #length = 0;

    #reserve(count) {
        const start = this.#length;
        this.#length += count;
        if (this.#length > this.#bytes.length) {
            const grown = new Uint8Array(Math.max(this.#length, this.#bytes.length * 2));
            grown.set(this.#bytes);
            this.#bytes = grown;
            this.#view = new DataView(grown.buffer);
        }
        return start;
    }

    #u32(value) {
        const at = this.#reserve(4);
        this.#view.setUint32(at, value, true);
    }

    #f64(value) {
        const at = this.#reserve(8);
        this.#view.setFloat64(at, value, true);
    }

    #tag(tag) {
        const at = this.#reserve(1);
        this.#bytes[at] = tag;
    }

    #block(bytes) {
        this.#u32(bytes.length);
        const at = this.#reserve(bytes.length);
        this.#bytes.set(bytes, at);
    }

    #object(entries) {
        this.#tag(TAG.object);
        this.#u32(entries.length);
        for (const [key, value] of entries) {
            this.#block(toUtf8.encode(String(key)));
            this.value(value);
        }
    }

    value(value) {
        if (value === undefined || value === null) this.#tag(TAG.undefined);
        else if (value === true || value === false) this.#tag(value ? TAG.true : TAG.false);
        else if (typeof value === "number") {
            this.#tag(TAG.number);
            this.#f64(value);
        } else if (typeof value === "bigint") {
            this.#tag(TAG.bigint);
            const at = this.#reserve(8);
            this.#view.setBigUint64(at, BigInt.asUintN(64, value), true);
        } else if (typeof value === "string") {
            this.#tag(TAG.text);
            this.#block(toUtf8.encode(value));
        } else if (value instanceof Uint8Array) {
            this.#tag(TAG.bytes);
            this.#block(value);
        } else if (ArrayBuffer.isView(value)) {
            this.#tag(TAG.f64Series);
            this.#u32(value.length);
            for (const item of value) this.#f64(Number(item));
        } else if (Array.isArray(value)) {
            this.#tag(TAG.list);
            this.#u32(value.length);
            for (const item of value) this.value(item);
        } else if (value instanceof Map) this.#object([...value]);
        else if (typeof value === "object") this.#object(Object.entries(value));
        else throw new Error(`the engine cannot take a ${typeof value}`);
        return this;
    }

    finish() {
        return this.#bytes.subarray(0, this.#length);
    }
}

class Reader {
    #bytes;
    #view;
    #at = 0;

    constructor(bytes) {
        this.#bytes = bytes;
        this.#view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    }

    #skip(count) {
        const start = this.#at;
        this.#at += count;
        return start;
    }

    #u32() {
        return this.#view.getUint32(this.#skip(4), true);
    }

    #block(itemSize) {
        const size = this.#u32() * itemSize;
        const start = this.#skip(size);
        // Copied, so a typed array starts on its own boundary and outlives the reply.
        return this.#bytes.slice(start, start + size);
    }

    value() {
        const tag = this.#bytes[this.#skip(1)];
        switch (tag) {
            case TAG.undefined: return undefined;
            case TAG.null: return null;
            case TAG.false: return false;
            case TAG.true: return true;
            case TAG.number: return this.#view.getFloat64(this.#skip(8), true);
            case TAG.bigint: return this.#view.getBigUint64(this.#skip(8), true);
            case TAG.text: return fromUtf8.decode(this.#block(1));
            case TAG.bytes: return this.#block(1);
            case TAG.f32Series: return new Float32Array(this.#block(4).buffer);
            case TAG.i32Series: return new Int32Array(this.#block(4).buffer);
            case TAG.list: {
                const count = this.#u32();
                const items = [];
                for (let i = 0; i < count; i++) items.push(this.value());
                return items;
            }
            case TAG.object: {
                const count = this.#u32();
                const object = {};
                for (let i = 0; i < count; i++) {
                    const key = fromUtf8.decode(this.#block(1));
                    const value = this.value();
                    if (value !== undefined) object[key] = value;
                }
                return object;
            }
            default: throw new Error(`the engine sent an unknown tag ${tag}`);
        }
    }
}

let engine;
let reply;
let onEvent;
let lastPanic;

const copyOut = (pointer, length) => new Uint8Array(engine.memory.buffer, pointer >>> 0, length >>> 0).slice();

const imports = {
    env: {
        honse_reply: (pointer, length) => { reply = copyOut(pointer, length); },
        honse_event: (kind, pointer, length) => { onEvent?.(kind, new Reader(copyOut(pointer, length)).value()); },
    },
};

function lend(bytes) {
    const pointer = engine.blood_alloc(Math.max(bytes.length, 1), 16) >>> 0;
    if (pointer === 0) throw new Error("the engine is out of memory");
    new Uint8Array(engine.memory.buffer, pointer, bytes.length).set(bytes);
    return pointer;
}

function call(name, ...args) {
    if (!engine) throw new Error("the engine is not loaded: await the default export or call initSync first");
    const label = toUtf8.encode(name);
    const input = new Writer().value(args).finish();
    const labelPointer = lend(label);
    const inputPointer = lend(input);
    let trapped = false;
    try {
        engine.honse_call(labelPointer, label.length, inputPointer, input.length);
    } catch (error) {
        if (error instanceof WebAssembly.RuntimeError) trapped = true;
        throw error;
    } finally {
        if (!trapped) {
            engine.blood_free(inputPointer, Math.max(input.length, 1));
            engine.blood_free(labelPointer, Math.max(label.length, 1));
        }
    }
    const answer = reply;
    reply = undefined;
    const value = new Reader(answer.subarray(1)).value();
    if (answer[0] !== 0) throw new Error(value);
    return value;
}

export const runRaceSim = (params) => call("runRaceSim", params);
export const runRaceReplay = (params) => call("runRaceReplay", params);
export const runCompare = (params) => call("runCompare", params);
export const runPlannerCompare = (params) => call("runPlannerCompare", params);
export const runBasinCompare = (params) => call("runBasinCompare", params);
export const runSkillRank = (params) => call("runSkillRank", params);
export const runContestedCompare = (params) => call("runContestedCompare", params);
export const knownConditionTokens = () => call("knownConditionTokens");
export const skillSupportReport = (skills) => call("skillSupportReport", skills);
export const staminaBudget = (params) => call("staminaBudget", params);
export const hpStrategyCoefficient = (strategy) => call("hpStrategyCoefficient", strategy);
export const maxHp = (stamina, strategy, distance) => call("maxHp", stamina, strategy, distance);
export const gutsHpBurnMultiplier = (guts) => call("gutsHpBurnMultiplier", guts);
export const skillActivationPercent = (baseWit) => call("skillActivationPercent", baseWit);
export const finishGapMeters = (seconds) => call("finishGapMeters", seconds);
export const finishMargin = (seconds) => call("finishMargin", seconds);
export function lastPanicMessage() {
    const message = lastPanic;
    lastPanic = undefined;
    return message;
}

/** State that lives on this side. `free` drops it, and using it afterwards throws. */
class Held {
    #state;

    constructor(state) {
        this.#state = state;
    }

    get held() {
        if (this.#state === undefined) throw new Error("this object was freed");
        return this.#state;
    }

    free() {
        this.#state = undefined;
    }

    [Symbol.dispose]() {
        this.free();
    }
}

export class WasmCompareAccumulator extends Held {
    constructor() {
        super([]);
    }

    runField(params) {
        this.held.push(call("tallyField", params));
    }

    runContested(params) {
        this.held.push(call("tallyContested", params));
    }

    runPaired(params) {
        this.held.push(call("tallyPaired", params));
    }

    merge(other) {
        this.held.push(...other.held);
    }

    finish() {
        return call("finishTallies", this.held);
    }
}

export class WasmSkillBaseline extends Held {
    constructor(baseline) {
        call("checkBaseline", baseline);
        super(baseline);
    }

    summarize(params) {
        return call("summarizeSkill", this.held, params);
    }

    payloads(params) {
        return call("skillPayloads", this.held, params);
    }
}

export class WasmPositionBaseline extends Held {
    constructor(baseline) {
        call("checkBaseline", baseline);
        super(baseline);
    }

    summarize(params) {
        return call("summarizePositions", this.held, params);
    }
}

export class WasmSkillRegionEvaluator extends Held {
    constructor(params) {
        call("checkSkillRegionParams", params);
        super(params);
    }

    evaluate(query) {
        return call("evaluateSkillRegions", this.held, query);
    }
}

const EVENT = { roundStart: 0, beforeTick: 1, afterRunnerTick: 2, runnerFinished: 3, roundEnd: 4 };

export class WasmRaceSimulator extends Held {
    #listeners = [];

    constructor(params) {
        super(params);
    }

    setOnRoundStart(callback) {
        this.#listeners[EVENT.roundStart] = callback;
    }

    setOnBeforeTick(callback) {
        this.#listeners[EVENT.beforeTick] = callback;
    }

    setOnAfterRunnerTick(callback) {
        this.#listeners[EVENT.afterRunnerTick] = callback;
    }

    setOnRunnerFinished(callback) {
        this.#listeners[EVENT.runnerFinished] = callback;
    }

    setOnRoundEnd(callback) {
        this.#listeners[EVENT.roundEnd] = callback;
    }

    run() {
        const listeners = this.#listeners;
        const wanted = listeners.reduce((bits, callback, kind) => (callback ? bits | (1 << kind) : bits), 0);
        const outer = onEvent;
        onEvent = (kind, value) => {
            // A listener that throws does not stop the race.
            try {
                if (kind === EVENT.roundEnd) listeners[kind]();
                else listeners[kind](value);
            } catch {}
        };
        try {
            return call("watchRace", this.held, wanted);
        } finally {
            onEvent = outer;
            this.free();
        }
    }
}

function start(instance) {
    engine = instance.exports;
    engine.__wasm_call_ctors?.();
    return engine;
}

export function initSync(options) {
    if (engine) return engine;
    const source = options?.module ?? options;
    const module = source instanceof WebAssembly.Module ? source : new WebAssembly.Module(source);
    return start(new WebAssembly.Instance(module, imports));
}

async function instantiate(source) {
    if (typeof Response === "function" && source instanceof Response) {
        if (!source.ok) throw new Error(`could not fetch the engine: ${source.status} ${source.statusText}`);
        const streams = WebAssembly.instantiateStreaming && source.headers.get("Content-Type") === "application/wasm";
        if (streams) return (await WebAssembly.instantiateStreaming(source, imports)).instance;
        return (await WebAssembly.instantiate(await source.arrayBuffer(), imports)).instance;
    }
    if (source instanceof WebAssembly.Module) return WebAssembly.instantiate(source, imports);
    return (await WebAssembly.instantiate(source, imports)).instance;
}

export default async function init(options) {
    if (engine) return engine;
    const given = await (options?.module_or_path ?? options);
    let source = given ?? new URL("uma_sim_wasm_bg.wasm", import.meta.url);
    const isAddress = typeof source === "string" || source instanceof URL
        || (typeof Request === "function" && source instanceof Request);
    if (isAddress) source = await fetch(source);
    const instance = await instantiate(source);
    return engine ?? start(instance);
}

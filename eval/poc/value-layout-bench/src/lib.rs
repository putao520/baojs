//! W1.1 representation microbenchmark carrier (design doc `docs/jit-value-64bit-design.md` §2.4).
//!
//! Standalone crate (mirrors the `bao/eval/poc/*` convention): zero dependency on baojs
//! interpreter crates, so it can be built and run on the farm without touching the production
//! workspace.
//!
//! - **Candidate A** (`ValueA`): NaN-boxed `Value(u64)` — 8 bytes. Numbers are raw `f64` bits;
//!   non-number values live in the quiet-NaN payload space: prefix bits 63..52 = `0xFFF`,
//!   4-bit tag at bits 48..51, 48-bit payload (32-bit handle index + 16-bit generation).
//! - **Candidate B3** (`ValueB3`): 16-byte `#[repr(C, u8)]` enum — tag u8 at offset 0, payload
//!   at offset 8 — whose heap variants carry an 8-byte `GcHandle { index: u32, generation: u32 }`
//!   instead of an `Rc` pointer (mirrors the W1.0 `value::layout` footprint; only the payload
//!   type changes from `Rc` to the handle).
//!
//! Workloads (frozen in `bench/cases.json`): arith-loop / object-property / string-concat.
//! Measurement mirrors baojs `--bench-wrapped` (`docs/oracle-execution-contract.md`):
//! N=0 startup floor (min of 5 samples) subtracted, 5 warmup runs, 3 measured runs, 3-run median.

use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GcHandle {
    pub index: u32,
    pub generation: u32,
}

impl GcHandle {
    pub const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }
}

// ---------------------------------------------------------------------------
// Candidate A: NaN-boxing.
// ---------------------------------------------------------------------------

/// Prefix bits 63..52 (12 bits) all one → value is a boxed (non-number) value.
/// Bits 51..48 hold the 4-bit tag; bits 47..0 hold the payload.
const BOX_PREFIX_MASK: u64 = 0xFFF0_0000_0000_0000;
const BOX_PAYLOAD_MASK: u64 = (1u64 << 48) - 1;
const BOX_TAG_SHIFT: u32 = 48;
const BOX_TAG_MASK: u64 = 0xF;
const CANONICAL_NAN: u64 = 0x7FF8_0000_0000_0000;

const TAGA_UNDEFINED: u8 = 0;
const TAGA_NULL: u8 = 1;
const TAGA_BOOLEAN: u8 = 2;
const TAGA_NUMBER: u8 = 3;
const TAGA_STRING: u8 = 6;
const TAGA_OBJECT: u8 = 7;
const TAGA_FUNCTION: u8 = 9;

#[derive(Clone, Copy)]
pub struct ValueA(u64);

impl ValueA {
    pub const fn undefined() -> Self {
        Self(BOX_PREFIX_MASK | ((TAGA_UNDEFINED as u64) << BOX_TAG_SHIFT))
    }

    pub const fn null() -> Self {
        Self(BOX_PREFIX_MASK | ((TAGA_NULL as u64) << BOX_TAG_SHIFT))
    }

    pub fn boolean(b: bool) -> Self {
        Self(BOX_PREFIX_MASK | ((TAGA_BOOLEAN as u64) << BOX_TAG_SHIFT) | ((b as u64) & 1))
    }

    pub fn number(f: f64) -> Self {
        if f.is_nan() {
            Self(CANONICAL_NAN)
        } else {
            Self(f.to_bits())
        }
    }

    fn boxed(tag: u8, h: GcHandle) -> Self {
        let payload = (h.index as u64 & 0xFFFF_FFFF) | ((h.generation as u64 & 0xFFFF) << 32);
        Self(BOX_PREFIX_MASK | ((tag as u64) << BOX_TAG_SHIFT) | payload)
    }

    pub fn string(h: GcHandle) -> Self {
        Self::boxed(TAGA_STRING, h)
    }

    pub fn object(h: GcHandle) -> Self {
        Self::boxed(TAGA_OBJECT, h)
    }

    pub fn function(h: GcHandle) -> Self {
        Self::boxed(TAGA_FUNCTION, h)
    }

    pub fn is_boxed(self) -> bool {
        (self.0 & BOX_PREFIX_MASK) == BOX_PREFIX_MASK
    }

    pub fn is_number(self) -> bool {
        !self.is_boxed()
    }

    pub fn as_number(self) -> Option<f64> {
        if self.is_boxed() {
            None
        } else {
            Some(f64::from_bits(self.0))
        }
    }

    pub fn tag(self) -> u8 {
        if self.is_boxed() {
            ((self.0 >> BOX_TAG_SHIFT) & BOX_TAG_MASK) as u8
        } else {
            TAGA_NUMBER
        }
    }

    pub fn handle(self) -> Option<GcHandle> {
        if !self.is_boxed() {
            return None;
        }
        match self.tag() {
            TAGA_STRING | TAGA_OBJECT | TAGA_FUNCTION => {
                let payload = self.0 & BOX_PAYLOAD_MASK;
                Some(GcHandle::new(
                    (payload & 0xFFFF_FFFF) as u32,
                    ((payload >> 32) & 0xFFFF) as u32,
                ))
            }
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Candidate B3: 16-byte #[repr(C, u8)] enum with GcHandle payload.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
#[repr(C, u8)]
pub enum ValueB3 {
    Undefined = 0,
    Null = 1,
    Boolean(bool) = 2,
    Number(f64) = 3,
    BigInt(GcHandle) = 4,
    Symbol(GcHandle) = 5,
    String(GcHandle) = 6,
    Object(GcHandle) = 7,
    WeakObject(GcHandle) = 8,
    Function(GcHandle) = 9,
}

impl ValueB3 {
    pub const fn undefined() -> Self {
        ValueB3::Undefined
    }

    pub const fn null() -> Self {
        ValueB3::Null
    }

    pub const fn boolean(b: bool) -> Self {
        ValueB3::Boolean(b)
    }

    pub const fn number(f: f64) -> Self {
        ValueB3::Number(f)
    }

    pub const fn string(h: GcHandle) -> Self {
        ValueB3::String(h)
    }

    pub const fn object(h: GcHandle) -> Self {
        ValueB3::Object(h)
    }

    pub const fn function(h: GcHandle) -> Self {
        ValueB3::Function(h)
    }

    pub fn is_number(self) -> bool {
        matches!(self, ValueB3::Number(_))
    }

    pub fn as_number(self) -> Option<f64> {
        match self {
            ValueB3::Number(f) => Some(f),
            _ => None,
        }
    }

    pub fn tag(self) -> u8 {
        match self {
            ValueB3::Undefined => 0,
            ValueB3::Null => 1,
            ValueB3::Boolean(_) => 2,
            ValueB3::Number(_) => 3,
            ValueB3::BigInt(_) => 4,
            ValueB3::Symbol(_) => 5,
            ValueB3::String(_) => 6,
            ValueB3::Object(_) => 7,
            ValueB3::WeakObject(_) => 8,
            ValueB3::Function(_) => 9,
        }
    }

    pub fn handle(self) -> Option<GcHandle> {
        match self {
            ValueB3::BigInt(h)
            | ValueB3::Symbol(h)
            | ValueB3::String(h)
            | ValueB3::Object(h)
            | ValueB3::WeakObject(h)
            | ValueB3::Function(h) => Some(h),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Trait abstracting both encodings so workloads are written once.
// ---------------------------------------------------------------------------

pub trait ValRep: Copy + 'static {
    const SIZE: usize;
    fn number(f: f64) -> Self;
    fn string(h: GcHandle) -> Self;
    fn object(h: GcHandle) -> Self;
    fn function(h: GcHandle) -> Self;
    fn is_number(self) -> bool;
    fn as_number(self) -> Option<f64>;
    fn tag(self) -> u8;
    fn handle(self) -> Option<GcHandle>;
}

impl ValRep for ValueA {
    const SIZE: usize = 8;
    fn number(f: f64) -> Self {
        ValueA::number(f)
    }
    fn string(h: GcHandle) -> Self {
        ValueA::string(h)
    }
    fn object(h: GcHandle) -> Self {
        ValueA::object(h)
    }
    fn function(h: GcHandle) -> Self {
        ValueA::function(h)
    }
    fn is_number(self) -> bool {
        ValueA::is_number(self)
    }
    fn as_number(self) -> Option<f64> {
        ValueA::as_number(self)
    }
    fn tag(self) -> u8 {
        ValueA::tag(self)
    }
    fn handle(self) -> Option<GcHandle> {
        ValueA::handle(self)
    }
}

impl ValRep for ValueB3 {
    const SIZE: usize = 16;
    fn number(f: f64) -> Self {
        ValueB3::number(f)
    }
    fn string(h: GcHandle) -> Self {
        ValueB3::string(h)
    }
    fn object(h: GcHandle) -> Self {
        ValueB3::object(h)
    }
    fn function(h: GcHandle) -> Self {
        ValueB3::function(h)
    }
    fn is_number(self) -> bool {
        ValueB3::is_number(self)
    }
    fn as_number(self) -> Option<f64> {
        ValueB3::as_number(self)
    }
    fn tag(self) -> u8 {
        ValueB3::tag(self)
    }
    fn handle(self) -> Option<GcHandle> {
        ValueB3::handle(self)
    }
}

// ---------------------------------------------------------------------------
// Miniature arena mimicking Heap/GcHandle semantics (slots + generations).
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct HeapTable {
    pub slots: Vec<Option<u32>>,
    pub generations: Vec<u32>,
    pub free: Vec<u32>,
}

impl HeapTable {
    pub fn alloc(&mut self) -> GcHandle {
        let (index, generation) = match self.free.pop() {
            Some(index) => {
                let generation = self.generations[index as usize] + 1;
                (index, generation)
            }
            None => {
                let index = u32::try_from(self.slots.len()).expect("slot index overflow");
                self.slots.push(None);
                self.generations.push(0);
                (index, 0)
            }
        };
        self.generations[index as usize] = generation;
        self.slots[index as usize] = Some(0);
        GcHandle::new(index, generation)
    }

    pub fn count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }
}

pub struct ObjectSlot {
    pub x: f64,
    #[allow(dead_code)]
    pub handle: GcHandle,
}

pub struct ObjectTable {
    pub slots: Vec<ObjectSlot>,
}

impl ObjectTable {
    pub fn new() -> Self {
        Self { slots: Vec::new() }
    }

    pub fn alloc(&mut self, heap: &mut HeapTable) -> GcHandle {
        let h = heap.alloc();
        self.slots.push(ObjectSlot { x: 0.0, handle: h });
        h
    }

    pub fn get_x(&self, h: GcHandle) -> f64 {
        self.slots[h.index as usize].x
    }

    pub fn set_x(&mut self, h: GcHandle, v: f64) {
        self.slots[h.index as usize].x = v;
    }
}

pub struct StringTable {
    pub slots: Vec<Vec<u16>>,
}

impl StringTable {
    pub fn new() -> Self {
        Self { slots: Vec::new() }
    }

    pub fn alloc(&mut self) -> GcHandle {
        let index = u32::try_from(self.slots.len()).expect("string slot overflow");
        self.slots.push(Vec::new());
        GcHandle::new(index, 0)
    }

    pub fn append(&mut self, h: GcHandle, units: &[u16]) {
        let slot = &mut self.slots[h.index as usize];
        slot.extend_from_slice(units);
    }

    pub fn len(&self, h: GcHandle) -> usize {
        self.slots[h.index as usize].len()
    }
}

// ---------------------------------------------------------------------------
// Workloads (generic over encoding).
// ---------------------------------------------------------------------------

/// Workload `arith-loop`: number-heavy body `s = s + i*3 - 1` plus a 65536-slot register array
/// analog of `Value`s (A working set 512KB vs B3 1MB — beyond L1 so slot width costs real
/// cache/bandwidth traffic; read index is a pseudo-random stride so prefetch cannot hide it).
/// Each iteration writes the new Number into slot `w = i % N` and reads back slot `r` hashed off
/// `w`; the read value feeds the sum. ~1/1024 operations allocate a heap object (handle
/// pressure, off the hot path). Returns the accumulated sum; benches fold it into a printed
/// sink so the loop cannot be dead-code-eliminated.
pub fn arith_loop<T: ValRep>(iters: u64, heap: &mut HeapTable) -> f64 {
    const N: usize = 1 << 16;
    let mask = N - 1;
    let mut slots: Vec<T> = (0..N).map(|_| T::number(0.0)).collect();
    let mut s: f64 = 0.0;
    let mut i: u64 = 0;
    while i < iters {
        let v = T::number((i as f64) * 3.0 - 1.0);
        let w = (i as usize) & mask;
        slots[w] = v;
        let r = w.wrapping_mul(2654435761).wrapping_add(12345) & mask;
        let x = slots[r].as_number().unwrap_or(0.0);
        s += x;
        if i & 0x3FF == 0 {
            let _h = heap.alloc();
        }
        i += 1;
    }
    s
}

/// Workload `object-property`: `o.x = o.x + i` but the property slot holds a `Value` so every
/// read/write copies the encoding itself. The ring of 4096 `Value` slots (A 32KB / B3 64KB
/// working set, spanning the L1 boundary) is read via a hashed index from slots written in
/// *prior* iterations (unknown variant tag, not constant-folded). Per iteration: read ring
/// slot's `as_number`, build `T::number(cur + i)`, write it back into the ring, decode a
/// different ring slot plus the object-handle `T::object(h)` and its tag; all accumulate into
/// `acc` (folded into a printed sink by the bench).
pub fn object_prop<T: ValRep>(iters: u64, heap: &mut HeapTable) -> f64 {
    const N: usize = 4096;
    let mask = N - 1;
    let mut objs = ObjectTable::new();
    let h = objs.alloc(heap);
    let mut props: Vec<T> = vec![T::number(0.0); N];
    let mut acc: f64 = 0.0;
    let mut i: u64 = 0;
    while i < iters {
        let w = (i as usize) & mask;
        let r = w.wrapping_mul(2654435761).wrapping_add(12345) & mask;
        let cur = props[w].as_number().unwrap_or(0.0);
        let nv = T::number(cur + (i as f64));
        props[w] = nv;
        let back = props[r].as_number().unwrap_or(0.5);
        let v = T::object(h);
        objs.set_x(h, back);
        acc += cur + back + v.tag() as f64 + objs.get_x(h);
        i += 1;
    }
    acc + props[(iters as usize) & mask].as_number().unwrap_or(0.0)
}

/// Workload `string-concat`: `s = s + "ab"` — rope/append plus `Value::String` handle copy.
/// Each iteration appends two units and stores the `T::string(h)` handle Value into a ring
/// slot, then decodes the previous ring slot's tag from memory (opaque tag — prior iteration);
/// the accumulated tag sum plus final length keeps both the handle copy and the decode on the
/// hot path. ~1/3 ops allocate a heap object (handle pressure).
pub fn string_concat<T: ValRep>(iters: u64, heap: &mut HeapTable) -> usize {
    let mut st = StringTable::new();
    let h = st.alloc();
    let mut rings: Vec<T> = vec![T::string(h); 8];
    let mut acc: u64 = 0;
    let mut i: u64 = 0;
    while i < iters {
        st.append(h, &[b'a' as u16, b'b' as u16]);
        let w = (i as usize) & 7;
        rings[w] = T::string(h);
        let r = (w + 1) & 7;
        acc = acc.wrapping_add(rings[r].tag() as u64);
        if i % 3 == 0 {
            let _h2 = heap.alloc();
        }
        i += 1;
    }
    let _ = acc;
    st.len(h)
}

// ---------------------------------------------------------------------------
// Measurement (mirrors baojs oracle_ns_per_op semantics).
// ---------------------------------------------------------------------------

pub fn startup_floor<F>(mut f: F) -> u64
where
    F: FnMut(u64),
{
    let mut floor = u64::MAX;
    for _ in 0..5 {
        let t = Instant::now();
        f(0);
        let elapsed = t.elapsed().as_nanos() as u64;
        floor = floor.min(elapsed);
    }
    floor
}

pub fn measure_once<F>(mut f: F, iters: u64, warmup: u64) -> Option<u64>
where
    F: FnMut(u64),
{
    for _ in 0..warmup {
        f(iters);
    }
    let floor = startup_floor(|n| f(n));
    let t = Instant::now();
    f(iters);
    let measured = t.elapsed().as_nanos() as u64;
    if iters == 0 || measured < floor {
        return None;
    }
    Some((measured - floor) / iters)
}

pub fn median_three(a: u64, b: u64, c: u64) -> u64 {
    let mut v = [a, b, c];
    v.sort();
    v[1]
}

pub fn run_three<F>(mut f: F, iters: u64, warmup: u64) -> Option<(u64, u64, u64)>
where
    F: FnMut(u64),
{
    let r1 = measure_once(&mut f, iters, warmup)?;
    let r2 = measure_once(&mut f, iters, warmup)?;
    let r3 = measure_once(&mut f, iters, warmup)?;
    Some((r1, r2, r3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valuea_layout_is_eight_bytes() {
        assert_eq!(core::mem::size_of::<ValueA>(), 8);
        assert_eq!(core::mem::align_of::<ValueA>(), 8);
    }

    #[test]
    fn valueb3_layout_is_sixteen_bytes() {
        assert_eq!(core::mem::size_of::<ValueB3>(), 16);
        assert_eq!(core::mem::align_of::<ValueB3>(), 8);
        assert_eq!(core::mem::size_of::<GcHandle>(), 8);
    }

    #[test]
    fn valuea_nanbox_tag_roundtrip() {
        let v = ValueA::number(1.5);
        assert!(v.is_number());
        assert_eq!(v.as_number(), Some(1.5));
        let h = GcHandle::new(7, 3);
        let o = ValueA::object(h);
        assert!(!o.is_number());
        assert_eq!(o.handle(), Some(h));
        assert!(ValueA::undefined().is_boxed());
        assert!(ValueA::number(f64::NAN).is_number());
    }

    #[test]
    fn valueb3_tag_roundtrip() {
        let v = ValueB3::number(2.25);
        assert!(v.is_number());
        assert_eq!(v.as_number(), Some(2.25));
        let h = GcHandle::new(42, 9);
        let o = ValueB3::object(h);
        assert_eq!(o.handle(), Some(h));
    }

    #[test]
    fn workloads_run_without_panic() {
        let mut heap = HeapTable::default();
        let _ = arith_loop::<ValueA>(100, &mut heap);
        let _ = arith_loop::<ValueB3>(100, &mut heap);
        let _ = object_prop::<ValueA>(50, &mut heap);
        let _ = object_prop::<ValueB3>(50, &mut heap);
        let _ = string_concat::<ValueA>(50, &mut heap);
        let _ = string_concat::<ValueB3>(50, &mut heap);
    }
}

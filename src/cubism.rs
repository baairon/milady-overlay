//! Live2D Cubism Core, loaded at runtime from the library deps.rs keeps
//! healthy.

use std::{
    alloc::{Layout, alloc_zeroed, dealloc},
    ffi::{CStr, c_char, c_void},
    path::Path,
    sync::OnceLock,
};

type M = *mut c_void;

macro_rules! api {
    ($($f:ident($($a:ty),*) $(-> $r:ty)?;)*) => {
        #[allow(non_snake_case)]
        pub struct Api { $($f: unsafe extern "C" fn($($a),*) $(-> $r)?,)* }
        impl Api {
            unsafe fn load(path: &Path) -> Result<Self, String> {
                let lib = unsafe { libloading::Library::new(path) }.map_err(|e| format!("Live2D core: {e}"))?;
                let api = Self { $($f: unsafe {
                    *lib.get(concat!(stringify!($f), "\0").as_bytes())
                        .map_err(|_| concat!("Live2D core lacks ", stringify!($f)))?
                },)* };
                // The functions live as long as the process.
                std::mem::forget(lib);
                Ok(api)
            }
        }
    };
}

api! {
    csmGetVersion() -> u32;
    csmHasMocConsistency(M, u32) -> i32;
    csmReviveMocInPlace(M, u32) -> M;
    csmGetSizeofModel(M) -> u32;
    csmInitializeModelInPlace(M, M, u32) -> M;
    csmUpdateModel(M);
    csmResetDrawableDynamicFlags(M);
    csmGetParameterCount(M) -> i32;
    csmGetParameterIds(M) -> *const *const c_char;
    csmGetParameterMinimumValues(M) -> *const f32;
    csmGetParameterMaximumValues(M) -> *const f32;
    csmGetParameterDefaultValues(M) -> *const f32;
    csmGetParameterValues(M) -> *mut f32;
    csmGetDrawableCount(M) -> i32;
    csmGetDrawableConstantFlags(M) -> *const u8;
    csmGetDrawableDynamicFlags(M) -> *const u8;
    csmGetDrawableTextureIndices(M) -> *const i32;
    csmGetDrawableOpacities(M) -> *const f32;
    csmGetDrawableMaskCounts(M) -> *const i32;
    csmGetDrawableMasks(M) -> *const *const i32;
    csmGetDrawableVertexCounts(M) -> *const i32;
    csmGetDrawableVertexPositions(M) -> *const *const [f32; 2];
    csmGetDrawableVertexUvs(M) -> *const *const [f32; 2];
    csmGetDrawableIndexCounts(M) -> *const i32;
    csmGetDrawableIndices(M) -> *const *const u16;
    csmGetDrawableMultiplyColors(M) -> *const [f32; 4];
    csmGetDrawableScreenColors(M) -> *const [f32; 4];
    csmGetRenderOrders(M) -> *const i32;
}

static CORE: OnceLock<(Api, String)> = OnceLock::new();

/// Loads the core once per process and returns its version.
pub fn load(path: &Path) -> Result<&'static str, String> {
    if CORE.get().is_none() {
        let api = unsafe { Api::load(path)? };
        let v = unsafe { (api.csmGetVersion)() };
        let _ = CORE.set((api, format!("{:02}.{:02}.{:04}", v >> 24, (v >> 16) & 0xff, v & 0xffff)));
    }
    Ok(&CORE.get().unwrap().1)
}

unsafe fn slice<'a, T>(p: *const T, n: usize) -> &'a [T] {
    if p.is_null() || n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(p, n) } }
}

/// Memory the core requires at a fixed alignment.
struct Block(*mut u8, Layout);

impl Block {
    fn new(size: usize, align: usize) -> Self {
        let layout = Layout::from_size_align(size.max(1), align).unwrap();
        let p = unsafe { alloc_zeroed(layout) };
        assert!(!p.is_null(), "out of memory");
        Block(p, layout)
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        unsafe { dealloc(self.0, self.1) }
    }
}

pub struct Model {
    api: &'static Api,
    m: M,
    _mem: Block,
    _moc: Block,
    pub count: usize,
    ids: Vec<String>,
    range: Vec<(f32, f32, f32)>,
}

impl Model {
    pub fn new(moc: &[u8]) -> Result<Self, String> {
        let api = &CORE.get().ok_or("Live2D core is not loaded")?.0;
        let len = moc.len() as u32;
        unsafe {
            let moc_mem = Block::new(moc.len(), 64);
            std::ptr::copy_nonoverlapping(moc.as_ptr(), moc_mem.0, moc.len());
            if (api.csmHasMocConsistency)(moc_mem.0.cast(), len) == 0 {
                return Err("the model file is damaged".into());
            }
            let moc_ptr = (api.csmReviveMocInPlace)(moc_mem.0.cast(), len);
            if moc_ptr.is_null() {
                return Err("the model needs a newer Live2D core".into());
            }
            let size = (api.csmGetSizeofModel)(moc_ptr);
            let mem = Block::new(size as usize, 16);
            let m = (api.csmInitializeModelInPlace)(moc_ptr, mem.0.cast(), size);
            if m.is_null() {
                return Err("Live2D could not set up the model".into());
            }
            let n = (api.csmGetParameterCount)(m) as usize;
            let ids = slice((api.csmGetParameterIds)(m), n)
                .iter()
                .map(|&p| CStr::from_ptr(p).to_string_lossy().into_owned())
                .collect();
            let (lo, hi, def) = (
                slice((api.csmGetParameterMinimumValues)(m), n),
                slice((api.csmGetParameterMaximumValues)(m), n),
                slice((api.csmGetParameterDefaultValues)(m), n),
            );
            let range = (0..n).map(|i| (lo[i], hi[i], def[i])).collect();
            let count = (api.csmGetDrawableCount)(m) as usize;
            let mut model = Model { api, m, _mem: mem, _moc: moc_mem, count, ids, range };
            model.update();
            Ok(model)
        }
    }

    pub fn param(&self, id: &str) -> Option<usize> {
        self.ids.iter().position(|p| p == id)
    }

    /// Sets a parameter, clamped to its range; `None` puts it back to its default.
    pub fn set(&mut self, i: usize, v: Option<f32>) {
        let (lo, hi, def) = self.range[i];
        unsafe { *(self.api.csmGetParameterValues)(self.m).add(i) = v.map_or(def, |v| v.clamp(lo, hi)) }
    }

    pub fn update(&mut self) {
        unsafe {
            (self.api.csmResetDrawableDynamicFlags)(self.m);
            (self.api.csmUpdateModel)(self.m);
        }
    }

    fn at<T: Copy>(&self, f: unsafe extern "C" fn(M) -> *const T, i: usize) -> T {
        unsafe { *f(self.m).add(i) }
    }

    /// Box around the visible art in model space: min x, min y, max x, max y.
    pub fn extent(&self) -> [f32; 4] {
        let mut e = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for i in (0..self.count).filter(|&i| self.visible(i) && self.opacity(i) > 0.0) {
            for p in self.positions(i) {
                e = [e[0].min(p[0]), e[1].min(p[1]), e[2].max(p[0]), e[3].max(p[1])];
            }
        }
        e
    }

    pub fn flags(&self, i: usize) -> u8 {
        self.at(self.api.csmGetDrawableConstantFlags, i)
    }
    pub fn visible(&self, i: usize) -> bool {
        self.at(self.api.csmGetDrawableDynamicFlags, i) & 1 != 0
    }
    pub fn texture(&self, i: usize) -> usize {
        self.at(self.api.csmGetDrawableTextureIndices, i) as usize
    }
    pub fn opacity(&self, i: usize) -> f32 {
        self.at(self.api.csmGetDrawableOpacities, i)
    }
    pub fn multiply(&self, i: usize) -> [f32; 4] {
        self.at(self.api.csmGetDrawableMultiplyColors, i)
    }
    pub fn screen(&self, i: usize) -> [f32; 4] {
        self.at(self.api.csmGetDrawableScreenColors, i)
    }
    pub fn order(&self, i: usize) -> i32 {
        self.at(self.api.csmGetRenderOrders, i)
    }
    pub fn masks(&self, i: usize) -> &[i32] {
        let n = self.at(self.api.csmGetDrawableMaskCounts, i) as usize;
        unsafe { slice(self.at(self.api.csmGetDrawableMasks, i), n) }
    }
    pub fn positions(&self, i: usize) -> &[[f32; 2]] {
        let n = self.at(self.api.csmGetDrawableVertexCounts, i) as usize;
        unsafe { slice(self.at(self.api.csmGetDrawableVertexPositions, i), n) }
    }
    pub fn uvs(&self, i: usize) -> &[[f32; 2]] {
        let n = self.at(self.api.csmGetDrawableVertexCounts, i) as usize;
        unsafe { slice(self.at(self.api.csmGetDrawableVertexUvs, i), n) }
    }
    pub fn indices(&self, i: usize) -> &[u16] {
        let n = self.at(self.api.csmGetDrawableIndexCounts, i) as usize;
        unsafe { slice(self.at(self.api.csmGetDrawableIndices, i), n) }
    }
}

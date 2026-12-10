//! Windows: Media Foundation for the camera, Windows ML for the models.

use super::{Frame, SIZE};
use windows::{
    AI::MachineLearning::*,
    Win32::{
        Media::MediaFoundation::*,
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree},
            WinRT::{
                IMemoryBufferByteAccess,
                ML::{ILearningModelSessionOptionsNative, ILearningModelSessionOptionsNative1},
            },
        },
    },
    core::{HSTRING, Interface, PWSTR, Result},
};

pub fn init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    }
}

unsafe fn devices() -> Result<Vec<IMFActivate>> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let (mut list, mut n) = (std::ptr::null_mut(), 0);
        MFEnumDeviceSources(&attrs, &mut list, &mut n)?;
        let found = (0..n as usize).filter_map(|i| (*list.add(i)).take()).collect();
        CoTaskMemFree(Some(list.cast()));
        Ok(found)
    }
}

/// Camera names in the order the tracker indexes them. Runs on a thread of
/// its own, so the caller's COM setup stays as it was.
pub fn cameras() -> Vec<String> {
    let list = || unsafe {
        init();
        devices()
            .unwrap_or_default()
            .iter()
            .map(|d| {
                let (mut name, mut len) = (PWSTR::null(), 0);
                match d.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut name, &mut len) {
                    Ok(()) => {
                        let s = name.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(name.0.cast()));
                        s
                    }
                    Err(_) => "Camera".into(),
                }
            })
            .collect()
    };
    std::thread::spawn(list).join().unwrap_or_default()
}

pub struct Camera {
    reader: IMFSourceReader,
    pub w: usize,
    pub h: usize,
    stride: isize,
}

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

impl Camera {
    /// Opens a camera at its smallest mode of at least 640 wide and 25 fps,
    /// with Media Foundation converting frames to BGRX.
    pub fn open(index: usize) -> std::result::Result<Self, String> {
        Self::open_mf(index).map_err(|e| e.message())
    }

    fn open_mf(index: usize) -> Result<Self> {
        unsafe {
            let device = devices()?.into_iter().nth(index).ok_or(windows::core::Error::empty())?;
            let source: IMFMediaSource = device.ActivateObject()?;
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.unwrap();
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &attrs)?;
            let mut best: Option<(u64, IMFMediaType)> = None;
            for k in 0.. {
                let Ok(t) = reader.GetNativeMediaType(STREAM, k) else { break };
                let size = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                let rate = t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0);
                let (w, h) = (size >> 32, size & 0xffff_ffff);
                let fps = (rate >> 32) as f32 / (rate & 0xffff_ffff).max(1) as f32;
                let area = if w >= 640 && fps >= 25.0 { w * h } else { u64::MAX - k as u64 };
                if best.as_ref().is_none_or(|b| area < b.0) {
                    best = Some((area, t));
                }
            }
            if let Some((_, t)) = best {
                reader.SetCurrentMediaType(STREAM, None, &t)?;
            }
            let rgb = MFCreateMediaType()?;
            rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(STREAM, None, &rgb)?;
            let cur = reader.GetCurrentMediaType(STREAM)?;
            let size = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (w, h) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
            let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(w as isize * 4, |s| s as i32 as isize);
            Ok(Camera { reader, w, h, stride })
        }
    }

    /// Waits for the next frame and stores it top-down.
    pub fn read(&mut self, f: &mut Frame) -> std::result::Result<bool, String> {
        self.read_mf(f).map_err(|e| e.message())
    }

    fn read_mf(&mut self, f: &mut Frame) -> Result<bool> {
        unsafe {
            let (mut sample, mut flags) = (None, 0);
            self.reader.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample))?;
            if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
                return Err(windows::core::Error::empty());
            }
            let Some(sample) = sample else { return Ok(false) };
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            let row = self.w * 4;
            (f.w, f.h) = (self.w, self.h);
            f.px.resize(row * self.h, 0);
            for y in 0..self.h {
                let src = if self.stride < 0 { (self.h - 1 - y) * row } else { y * self.stride as usize };
                std::ptr::copy_nonoverlapping(p.add(src), f.px.as_mut_ptr().add(y * row), row);
            }
            buf.Unlock()?;
            Ok(true)
        }
    }
}

pub struct Net {
    session: LearningModelSession,
    input: HSTRING,
    outputs: Vec<HSTRING>,
}

impl Net {
    /// Windows ML reads models from files, so the built-in one is written to
    /// the data folder whenever the copy there differs.
    pub fn new(name: &str, model: &[u8]) -> std::result::Result<Self, String> {
        let path = crate::deps::home().join("deps").join("openseeface").join(name);
        if std::fs::read(&path).ok().as_deref() != Some(model) {
            crate::deps::write(&path, model)?;
        }
        Self::load(&path).map_err(|e| e.message())
    }

    fn load(path: &std::path::Path) -> Result<Self> {
        let model = LearningModel::LoadFromFilePath(&HSTRING::from(path.as_os_str()))?;
        let input = model.InputFeatures()?.GetAt(0)?.Name()?;
        let outs = model.OutputFeatures()?;
        let outputs = (0..outs.Size()?).map(|i| outs.GetAt(i)?.Name()).collect::<Result<_>>()?;
        let device = LearningModelDevice::Create(LearningModelDeviceKind::Cpu)?;
        // Two threads that sleep between frames: the default pool spins every
        // core it has while it waits for the next one.
        let options = LearningModelSessionOptions::new()?;
        unsafe {
            options.cast::<ILearningModelSessionOptionsNative>()?.SetIntraOpNumThreadsOverride(2)?;
            if let Ok(spin) = options.cast::<ILearningModelSessionOptionsNative1>() {
                spin.SetIntraOpThreadSpinning(0)?;
            }
        }
        let session = LearningModelSession::CreateFromModelOnDeviceWithSessionOptions(&model, &device, &options)?;
        Ok(Net { session, input, outputs })
    }

    pub fn run(&self, data: &[f32]) -> std::result::Result<Vec<Vec<f32>>, String> {
        self.evaluate(data).map_err(|e| e.message())
    }

    fn evaluate(&self, data: &[f32]) -> Result<Vec<Vec<f32>>> {
        let binding = LearningModelBinding::CreateFromSession(&self.session)?;
        let shape = [1, 3, SIZE as i64, SIZE as i64];
        binding.Bind(&self.input, &TensorFloat::CreateFromShapeArrayAndDataArray(&shape, data)?)?;
        let result = self.session.Evaluate(&binding, &HSTRING::new())?.Outputs()?;
        self.outputs
            .iter()
            .map(|name| unsafe {
                let tensor: TensorFloat = result.Lookup(name)?.cast()?;
                let access: IMemoryBufferByteAccess = tensor.CreateReference()?.cast()?;
                let (mut p, mut n) = (std::ptr::null_mut(), 0);
                access.GetBuffer(&mut p, &mut n)?;
                Ok(std::slice::from_raw_parts(p.cast::<f32>(), n as usize / 4).to_vec())
            })
            .collect()
    }
}

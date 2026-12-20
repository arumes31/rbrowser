use crate::{AudioChunk, Info, VideoFrame};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Interface, PCWSTR, Result};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

/// Decodes one media file. Not `Send`: create and use it on one thread.
pub struct Decoder {
    reader: IMFSourceReader,
    pub info: Info,
    stride: i32,
    channels: u16,
    sample_rate: u32,
}

impl Decoder {
    /// `mime` is the container type, e.g. "video/mp4".
    pub fn open(bytes: &[u8], mime: &str) -> Result<Self> {
        unsafe {
            // Both calls may already have run on this thread; that is fine.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let stream = SHCreateMemStream(Some(bytes)).ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY))?;
            let byte_stream = MFCreateMFByteStreamOnStream(&stream)?;
            if let Ok(attrs) = byte_stream.cast::<IMFAttributes>() {
                let mime: Vec<u16> = mime.encode_utf16().chain([0]).collect();
                let _ = attrs.SetString(&MF_BYTESTREAM_CONTENT_TYPE, PCWSTR(mime.as_ptr()));
            }
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.unwrap();
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?; // YUV -> RGB32
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            let reader = MFCreateSourceReaderFromByteStream(&byte_stream, &attrs)?;

            let mut info = Info::default();
            let video = MFCreateMediaType()?;
            video.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            video.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            let mut stride = 0;
            if reader.SetCurrentMediaType(VIDEO, None, &video).is_ok() {
                let current = reader.GetCurrentMediaType(VIDEO)?;
                let size = current.GetUINT64(&MF_MT_FRAME_SIZE)?;
                (info.width, info.height) = ((size >> 32) as u32, size as u32);
                stride = current.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or(info.width as i32 * 4);
                info.has_video = true;
            }
            let audio = MFCreateMediaType()?;
            audio.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            audio.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            let (mut channels, mut sample_rate) = (0, 0);
            if reader.SetCurrentMediaType(AUDIO, None, &audio).is_ok() {
                let current = reader.GetCurrentMediaType(AUDIO)?;
                channels = current.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? as u16;
                sample_rate = current.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
                info.has_audio = true;
            }
            if let Ok(d) = reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION) {
                info.duration_us = u64::try_from(&d).map(|t| t as i64 / 10).unwrap_or(0);
            }
            Ok(Self { reader, info, stride, channels, sample_rate })
        }
    }

    /// The next picture, or `None` at the end.
    pub fn next_video(&mut self) -> Result<Option<VideoFrame>> {
        if !self.info.has_video {
            return Ok(None);
        }
        let Some((pts, sample)) = self.read(VIDEO)? else { return Ok(None) };
        let (w, h) = (self.info.width as usize, self.info.height as usize);
        let mut bgra = vec![0u8; w * h * 4];
        with_bytes(&sample, |src| {
            let stride = self.stride.unsigned_abs() as usize;
            for y in 0..h {
                // A negative stride means the rows are stored bottom-up.
                let row = if self.stride < 0 { h - 1 - y } else { y };
                let from = &src[row * stride..row * stride + w * 4];
                let to = &mut bgra[y * w * 4..(y + 1) * w * 4];
                to.copy_from_slice(from);
                to.chunks_exact_mut(4).for_each(|p| p[3] = 255); // RGB32 leaves X undefined
            }
        })?;
        Ok(Some(VideoFrame { pts_us: pts, width: w as u32, height: h as u32, bgra }))
    }

    /// The next run of audio, or `None` at the end.
    pub fn next_audio(&mut self) -> Result<Option<AudioChunk>> {
        if !self.info.has_audio {
            return Ok(None);
        }
        let Some((pts, sample)) = self.read(AUDIO)? else { return Ok(None) };
        let mut samples = Vec::new();
        with_bytes(&sample, |src| {
            samples = src.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        })?;
        Ok(Some(AudioChunk { pts_us: pts, channels: self.channels, sample_rate: self.sample_rate, samples }))
    }

    /// Jumps to a time; the next frames start at the key frame before it.
    pub fn seek(&mut self, us: i64) -> Result<()> {
        let position = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(us * 10);
        unsafe { self.reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &position) }
    }

    fn read(&mut self, stream: u32) -> Result<Option<(i64, IMFSample)>> {
        loop {
            let (mut flags, mut ts, mut sample) = (0u32, 0i64, None);
            unsafe { self.reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))? };
            if std::env::var_os("RB_MEDIA_DEBUG").is_some() { eprintln!("read stream={stream:#x} flags={flags:#x} ts={ts} sample={}", sample.is_some()); }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
            // Gaps and format changes come without a sample; read on.
            if let Some(s) = sample {
                return Ok(Some((ts / 10, s)));
            }
        }
    }
}

fn with_bytes(sample: &IMFSample, f: impl FnOnce(&[u8])) -> Result<()> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
        buffer.Lock(&mut ptr, None, Some(&mut len))?;
        f(std::slice::from_raw_parts(ptr, len as usize));
        buffer.Unlock()
    }
}

use crate::{AudioChunk, Info, VideoFrame};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{GUID, Interface, PCWSTR, Result};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

/// Decodes one media file. Not `Send`: create and use it on one thread.
pub struct Decoder {
    reader: IMFSourceReader,
    pub info: Info,
    stride: i32,
    /// Top-left of the displayed area inside the decoded picture (1080p decodes as 1088 rows).
    crop: (u32, u32),
    channels: u16,
    sample_rate: u32,
}

/// Whether a decoder for this video subtype is installed (HEVC comes as an optional
/// Store extension, so many machines have none).
pub fn has_video_decoder(subtype: GUID) -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
            return false;
        }
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
        let (mut list, mut count) = (std::ptr::null_mut(), 0u32);
        let found = MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_ALL, Some(&input), None, &mut list, &mut count).is_ok() && count > 0;
        if !list.is_null() {
            for i in 0..count as usize {
                drop((*list.add(i)).take());
            }
            CoTaskMemFree(Some(list as *const _));
        }
        found
    }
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
            // YUV -> RGB32. The advanced processor (XVP) converts 3-4 times as fast as the plain
            // one (720p: about 160 instead of 45 pictures/s on a busy machine), which could not
            // keep up with 60 pictures/s streams: playback then ran in slow motion.
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            let reader = MFCreateSourceReaderFromByteStream(&byte_stream, &attrs)?;

            let mut info = Info::default();
            let video = MFCreateMediaType()?;
            video.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            video.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            let (mut stride, mut crop) = (0, (0, 0));
            if reader.SetCurrentMediaType(VIDEO, None, &video).is_ok() {
                (info.width, info.height, stride, crop) = video_format(&reader)?;
                info.has_video = true;
            }
            let audio = MFCreateMediaType()?;
            audio.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            audio.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            let (mut channels, mut sample_rate) = (0, 0);
            if reader.SetCurrentMediaType(AUDIO, None, &audio).is_ok() {
                (channels, sample_rate) = audio_format(&reader)?;
                info.has_audio = true;
            }
            if let Ok(d) = reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION) {
                info.duration_us = u64::try_from(&d).map(|t| t as i64 / 10).unwrap_or(0);
            }
            Ok(Self { reader, info, stride, crop, channels, sample_rate })
        }
    }

    /// The next picture, or `None` at the end.
    pub fn next_video(&mut self) -> Result<Option<VideoFrame>> {
        if !self.info.has_video {
            return Ok(None);
        }
        let Some((pts, sample)) = self.read(VIDEO)? else { return Ok(None) };
        let (w, h) = (self.info.width as usize, self.info.height as usize);
        let (cx, cy) = (self.crop.0 as usize, self.crop.1 as usize);
        let mut bgra = vec![0u8; w * h * 4];
        // Rows start at `first` and are `pitch` bytes apart (negative: stored bottom-up).
        let mut copy = |src: &[u8], first: isize, pitch: isize| {
            for y in 0..h {
                let at = first + (y + cy) as isize * pitch + (cx * 4) as isize;
                let Some(from) = usize::try_from(at).ok().and_then(|at| src.get(at..at + w * 4)) else { return };
                let to = &mut bgra[y * w * 4..(y + 1) * w * 4];
                to.copy_from_slice(from);
                to.chunks_exact_mut(4).for_each(|p| p[3] = 255); // RGB32 leaves X undefined
            }
        };
        unsafe {
            // The real pitch is the buffer's: decoders pad rows (854 wide is stored wider), which
            // the media type's default stride does not say.
            let two_d = if sample.GetBufferCount()? == 1 { sample.GetBufferByIndex(0)?.cast::<IMF2DBuffer2>().ok() } else { None };
            match two_d {
                Some(b) => {
                    let (mut row0, mut pitch, mut start, mut len) = (std::ptr::null_mut(), 0i32, std::ptr::null_mut(), 0u32);
                    b.Lock2DSize(MF2DBuffer_LockFlags_Read, &mut row0, &mut pitch, &mut start, &mut len)?;
                    let src = std::slice::from_raw_parts(start, len as usize);
                    copy(src, row0.offset_from(start), pitch as isize);
                    b.Unlock2D()?;
                }
                None => with_bytes(&sample, |src| {
                    let pitch = self.stride as isize;
                    let rows = src.len() as isize / pitch.abs().max(1);
                    copy(src, if pitch < 0 { (rows - 1) * -pitch } else { 0 }, pitch);
                })?,
            }
        }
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

    /// Reads only pictures (`video`) or only sound: Media Foundation queues samples of a
    /// selected stream nobody reads, so a one-stream reader must deselect the other.
    pub fn select_only(&mut self, video: bool) {
        unsafe {
            let _ = self.reader.SetStreamSelection(if video { AUDIO } else { VIDEO }, false);
        }
        if video { self.info.has_audio = false } else { self.info.has_video = false }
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
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                if stream == VIDEO {
                    (self.info.width, self.info.height, self.stride, self.crop) = unsafe { video_format(&self.reader)? };
                } else {
                    // HE-AAC may tell its real rate only once the first frames are decoded.
                    (self.channels, self.sample_rate) = unsafe { audio_format(&self.reader)? };
                }
            }
            // Gaps and format changes come without a sample; read on.
            if let Some(s) = sample {
                return Ok(Some((ts / 10, s)));
            }
        }
    }
}

/// Channels and sample rate of the current sound type.
unsafe fn audio_format(reader: &IMFSourceReader) -> Result<(u16, u32)> {
    unsafe {
        let current = reader.GetCurrentMediaType(AUDIO)?;
        Ok((current.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? as u16, current.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?))
    }
}

/// Displayed size, default stride and the displayed area's offset of the current video type.
unsafe fn video_format(reader: &IMFSourceReader) -> Result<(u32, u32, i32, (u32, u32))> {
    unsafe {
        let current = reader.GetCurrentMediaType(VIDEO)?;
        let size = current.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (mut w, mut h) = ((size >> 32) as u32, size as u32);
        let stride = current.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or(w as i32 * 4);
        let mut crop = (0, 0);
        let mut area = MFVideoArea::default();
        let bytes = std::slice::from_raw_parts_mut(&mut area as *mut MFVideoArea as *mut u8, std::mem::size_of::<MFVideoArea>());
        if current.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).is_ok() && area.Area.cx > 0 && area.Area.cy > 0 {
            crop = (area.OffsetX.value.max(0) as u32, area.OffsetY.value.max(0) as u32);
            w = (area.Area.cx as u32).min(w - crop.0.min(w));
            h = (area.Area.cy as u32).min(h - crop.1.min(h));
        }
        Ok((w, h, stride, crop))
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

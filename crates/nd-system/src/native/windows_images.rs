//! The Windows Imaging Component as an image decoder: whatever codecs the system has, HEIF, AVIF,
//! JPEG XL and raw ones from the Store included.

use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Shell::SHCreateMemStream;

use crate::DecodedImage;

/// Decodes a picture of at most `most` pixels.
pub fn decode(bytes: &[u8], most: u64) -> Result<DecodedImage, String> {
    let read = || -> windows::core::Result<Option<DecodedImage>> {
        unsafe {
            // Fails harmlessly on a thread that already chose an apartment.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let Some(stream) = SHCreateMemStream(Some(bytes)) else { return Ok(None) };
            let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
            let converter = factory.CreateFormatConverter()?;
            converter.Initialize(
                &decoder.GetFrame(0)?,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.,
                WICBitmapPaletteTypeCustom,
            )?;
            let (mut width, mut height) = (0, 0);
            converter.GetSize(&mut width, &mut height)?;
            if u64::from(width) * u64::from(height) > most {
                return Ok(None);
            }
            let mut rgba = vec![0; width as usize * height as usize * 4];
            converter.CopyPixels(std::ptr::null(), width * 4, &mut rgba)?;
            Ok(Some(DecodedImage { width, height, rgba, icc: None }))
        }
    };
    read().map_err(|e| e.message())?.ok_or_else(|| "too large to show".to_owned())
}

//! ImageIO as an image decoder: HEIC, AVIF, JPEG XL and cameras' raw files.

use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize, kCFBooleanTrue,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceThumbnailMaxPixelSize,
};

use crate::DecodedImage;

/// The longest side it decodes to, more than any screen shows.
const MAX_SIDE: i32 = 8192;

/// The pixels the header claims.
fn pixels(source: &CGImageSource) -> Option<u64> {
    // SAFETY: ImageIO's dictionary has string keys, and these two hold numbers.
    unsafe {
        let about = source.properties_at_index(0, None)?;
        let about: &CFDictionary<CFString, CFType> = about.cast_unchecked();
        let side = |key: &CFString| about.get(key)?.downcast::<CFNumber>().ok()?.as_i64();
        Some(side(kCGImagePropertyPixelWidth)?.max(0) as u64 * side(kCGImagePropertyPixelHeight)?.max(0) as u64)
    }
}

/// Decodes a picture that claims at most `most` pixels.
pub fn decode(bytes: &[u8], most: u64) -> Result<DecodedImage, String> {
    let data = CFData::from_bytes(bytes);
    let yes: &CFBoolean = unsafe { kCFBooleanTrue }.ok_or("no CFBoolean")?;
    let side = CFNumber::new_i32(MAX_SIDE);
    // A thumbnail is the one ImageIO turns upright by the file's orientation.
    let options: CFRetained<CFDictionary<CFString, CFType>> = unsafe {
        CFDictionary::from_slices(
            &[
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceThumbnailMaxPixelSize,
            ],
            &[yes.as_ref(), yes.as_ref(), side.as_ref()],
        )
    };
    let image = unsafe {
        let source = CGImageSource::with_data(&data, None).ok_or("not a picture")?;
        if pixels(&source).is_some_and(|pixels| pixels > most) {
            return Err("too large to show".to_owned());
        }
        source.thumbnail_at_index(0, Some(options.as_opaque())).ok_or("not a picture")?
    };
    let (width, height) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    let mut rgba = vec![0u8; width * height * 4];
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).ok_or("no sRGB")?;
    let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    let context =
        unsafe { CGBitmapContextCreate(rgba.as_mut_ptr().cast(), width, height, 8, width * 4, Some(&space), info) }
            .ok_or("no bitmap")?;
    let rect = CGRect { origin: CGPoint { x: 0., y: 0. }, size: CGSize { width: width as f64, height: height as f64 } };
    CGContext::draw_image(Some(&context), rect, Some(&image));
    drop(context);
    // The file is decoded as it is drawn, and one that fails there leaves nothing.
    let info = CGImage::alpha_info(Some(&image));
    let opaque = [CGImageAlphaInfo::None, CGImageAlphaInfo::NoneSkipFirst, CGImageAlphaInfo::NoneSkipLast];
    if opaque.contains(&info) && rgba.iter().all(|b| *b == 0) {
        return Err("the system's decoder failed on this file".to_owned());
    }
    for px in rgba.as_chunks_mut::<4>().0 {
        let alpha = u16::from(px[3]);
        if alpha > 0 && alpha < 255 {
            for c in &mut px[..3] {
                *c = (u16::from(*c) * 255 / alpha).min(255) as u8;
            }
        }
    }
    Ok(DecodedImage { width: width as u32, height: height as u32, rgba, icc: None })
}

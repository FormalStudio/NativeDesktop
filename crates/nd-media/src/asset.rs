use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{AVAssetReferenceRestrictions, AVURLAssetReferenceRestrictionsKey};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

/// The options of an `AVURLAsset` of a local file: a movie that keeps its pictures or sound in
/// another file or at an address does not get at them.
pub fn options_for_file() -> Retained<NSDictionary<NSString, AnyObject>> {
    let all = NSNumber::new_usize(AVAssetReferenceRestrictions::ForbidAll.0);
    // SAFETY: a constant of the framework this crate links.
    let key = unsafe { AVURLAssetReferenceRestrictionsKey };
    NSDictionary::from_slices(&[key], &[&*all as &AnyObject])
}

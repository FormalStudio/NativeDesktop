//! Media and content (M6): the image pipeline and `image()`, media transport (`seek_bar`,
//! `player_bar`), the zoomable `image_view`, synced lyrics, the sideways `shelf`, the chat `composer`, `chat_bubble`
//! rows, `avatar`s and `video`.
//!
//! Every rule lives here, backend-neutral and tested on `TestBackend`; backends draw the kinds
//! and turn input into the models' calls. Where the platform has the control (a text view, a
//! button, a slider, a scroll view) the composed pieces use it; the seek bar, lyrics, bubbles
//! and avatars have no system control anywhere and are drawn from theme tokens.

mod ask;
mod chat;
mod clock;
mod composer;
mod decode;
mod equalizer;
mod formats;
mod hover;
mod image;
mod image_view;
mod lyrics;
pub mod pipeline;
mod player_layout;
mod shelf;
mod sniff;
mod stamp;
mod svg;
mod transport;
mod video;

pub use ask::serve_pictures;
pub use chat::{
    AVATAR_COLUMN, AVATAR_GROUP_SCALE, Avatar, AvatarKind, AvatarProps, BUBBLE, BubbleMetrics, BubbleSide, ChatBubble,
    ChatBubbleKind, ChatBubbleProps, ChatMessage, MONOGRAM_MIN, Person, Reaction, RunPosition, avatar, avatar_group,
    bubble_corners, chat_bubble, chat_row, group_layout, initials, is_emoji_only, monogram_size,
};
pub use clock::{PlaybackClock, format_clock, parse_clock};
pub use composer::{
    ATTACHMENT_THUMB, Attachment, COMPOSER_LINES, COMPOSER_ROW, Composer, ComposerEvent, Draft, Outgoing, composer,
};
pub use decode::{NO_PICTURE, NOT_OPENED, TOO_LARGE};
pub use equalizer::{
    EQUALIZER, Equalizer, EqualizerKind, EqualizerMetrics, EqualizerProps, bar_frames as equalizer_bars, equalizer,
    level as equalizer_level,
};
pub use formats::{SystemDecoder, SystemImage, guarded, set_system_decoder};
pub use hover::{ArtworkActions, BuildMenu, OnPlay, artwork_actions, hover_menu_button};
pub use image::{
    Image, ImageFailed, ImageKind, ImageLoaded, ImageProps, Told, UNKNOWN_ASPECT, image, image_placeholder,
};
pub use image_view::{
    ImageView, ImageViewKind, ImageViewProps, ImageZoom, ImageZoomed, MAX_ZOOM, ZOOM_STEP, ZoomTo, decode_box,
    fit_zoom, image_view,
};
pub use lyrics::{
    ANCHOR_AT, DEPTH_BLUR, DEPTH_OPACITY, Follow, LIT_SCALE, LIT_SCALE_CURVE, Lit, LyricClicked, LyricLine, LyricWord,
    Lyrics, LyricsFollowChanged, LyricsKind, LyricsModel, LyricsProps, LyricsView, Row as LyricRow,
    RowKind as LyricRowKind, RowWord as LyricRowWord, SCROLL, SCROLL_CURVE, UNLIT_SCALE, anchor_y, bezier, depth_blur,
    depth_opacity, follow_offset, interlude_fill, lit_at, lyrics_view, row_depth, rows as lyric_rows, word_fill,
};
pub use pipeline::{DecodeRequest, Decoded, ImageFit, ImagePipeline, ImageSource, data_url_bytes};
pub use player_layout::{HEADER_ART, PlayerLayout, PlayerLayoutState, WIDE_FROM, player_layout};
pub use shelf::{
    Shelf, ShelfArrows, ShelfHandle, ShelfKind, ShelfProps, ShelfScroll, ShelfScrolled, scroll_target, shelf,
    snap_offset,
};
pub use stamp::{FileStamp, FileState, FileVersion, OpenedFile, is_changed, not_read};
pub use transport::{
    NowPlaying, PILL, PillMetrics, PlayerBar, SEEK, SeekBar, SeekBarKind, SeekBarProps, SeekMetrics, SeekModel,
    SeekPhase, Seeked, TransportCommand, TransportLayout, player_bar, seek_bar, volume_icon,
};
pub use video::{Video, VideoEnded, VideoFailed, VideoKind, VideoProgress, VideoProps, VideoReady, video};

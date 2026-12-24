/// Level of local feedback; errors are appended to the transcript while
/// non-error notices surface as transient UI toasts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Normal,
    Success,
    Warning,
    Error,
}

/// Represents the state of an asynchronous or stream provider, modeled after Riverpod's `AsyncValue`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsyncValue<T, E = &'static str> {
    Loading,
    Data(T),
    Error(E),
}

impl<T, E> AsyncValue<T, E> {
    pub const fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    pub const fn has_value(&self) -> bool {
        matches!(self, Self::Data(_))
    }

    pub const fn has_error(&self) -> bool {
        matches!(self, Self::Error(_))
    }

    pub const fn value(&self) -> Option<&T> {
        match self {
            Self::Data(value) => Some(value),
            Self::Loading | Self::Error(_) => None,
        }
    }

    pub fn into_value(self) -> Option<T> {
        match self {
            Self::Data(value) => Some(value),
            Self::Loading | Self::Error(_) => None,
        }
    }

    pub const fn error(&self) -> Option<&E> {
        match self {
            Self::Error(err) => Some(err),
            Self::Loading | Self::Data(_) => None,
        }
    }

    pub fn into_error(self) -> Option<E> {
        match self {
            Self::Error(err) => Some(err),
            Self::Loading | Self::Data(_) => None,
        }
    }

    pub fn map<U, F>(self, f: F) -> AsyncValue<U, E>
    where
        F: FnOnce(T) -> U,
    {
        match self {
            Self::Loading => AsyncValue::Loading,
            Self::Data(value) => AsyncValue::Data(f(value)),
            Self::Error(err) => AsyncValue::Error(err),
        }
    }

    /// Pattern-matches all three states ergonomically, mirroring Riverpod's `asyncValue.when(...)`.
    pub fn when<R, FData, FErr, FLoad>(
        &self,
        data: FData,
        error: FErr,
        loading: FLoad,
    ) -> R
    where
        FData: FnOnce(&T) -> R,
        FErr: FnOnce(&E) -> R,
        FLoad: FnOnce() -> R,
    {
        match self {
            Self::Data(v) => data(v),
            Self::Error(e) => error(e),
            Self::Loading => loading(),
        }
    }
}

#[allow(clippy::derivable_impls)] // Manual impl avoids requiring `T: Default` and `E: Default`.
impl<T, E> Default for AsyncValue<T, E> {
    fn default() -> Self {
        Self::Loading
    }
}

impl<T, E> From<Result<T, E>> for AsyncValue<T, E> {
    fn from(result: Result<T, E>) -> Self {
        match result {
            Ok(value) => Self::Data(value),
            Err(err) => Self::Error(err),
        }
    }
}

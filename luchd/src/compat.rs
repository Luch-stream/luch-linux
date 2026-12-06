//! Rust 1.87 (the newest for Elbrus, e2k) lacks slice::as_chunks, stable since 1.88: the same as a trait, which
//! rustc prefers to the unstable inherent method there. Drop it when e2k has Rust 1.88.

pub trait AsChunks<T> {
    fn as_chunks<const N: usize>(&self) -> (&[[T; N]], &[T]);
}

impl<T> AsChunks<T> for [T] {
    fn as_chunks<const N: usize>(&self) -> (&[[T; N]], &[T]) {
        assert!(N != 0);
        let len = self.len() / N;
        let (whole, rest) = self.split_at(len * N);
        // SAFETY: `whole` is len * N items of T in a row, the layout of len arrays [T; N].
        let whole = unsafe { std::slice::from_raw_parts(whole.as_ptr().cast::<[T; N]>(), len) };
        (whole, rest)
    }
}

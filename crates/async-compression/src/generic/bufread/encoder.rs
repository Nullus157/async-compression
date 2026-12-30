use crate::{
    codecs::EncodeV2,
    core::util::{PartialBuffer, WriteBuffer},
};
use std::{io::Result, ops::ControlFlow, panic::AssertUnwindSafe};

#[derive(Debug)]
enum State {
    /// Whether anything was encoded since the last flush.
    Encoding(bool),
    Flushing,
    Finishing,
    Done,
    Error(AssertUnwindSafe<std::io::Error>),
}

#[derive(Debug)]
pub struct Encoder {
    state: State,
    /// Error of the inner reader which is returned after the data that was read before it.
    reader_error: Option<AssertUnwindSafe<std::io::Error>>,
}

impl Default for Encoder {
    fn default() -> Self {
        Self {
            state: State::Encoding(false),
            reader_error: None,
        }
    }
}

impl Encoder {
    /// Whether a flush, the finish or an error has to be completed before polling for more data.
    pub fn has_unfinished_work(&self) -> bool {
        !matches!(self.state, State::Encoding(_))
    }

    /// Returns `err` from this read, or from the next one if there is already some output.
    pub fn on_reader_error(&mut self, err: std::io::Error, output: &WriteBuffer<'_>) -> Result<()> {
        if output.written_len() > 0 {
            self.reader_error = Some(AssertUnwindSafe(err));
            Ok(())
        } else {
            Err(err)
        }
    }

    pub fn take_reader_error(&mut self) -> Option<std::io::Error> {
        self.reader_error.take().map(|err| err.0)
    }

    /// `input` - should be `None` if `Poll::Pending`.
    pub fn do_poll_read(
        &mut self,
        output: &mut WriteBuffer<'_>,
        encoder: &mut dyn EncodeV2,
        mut input: Option<&mut PartialBuffer<&[u8]>>,
    ) -> ControlFlow<Result<()>> {
        loop {
            self.state = match &mut self.state {
                State::Encoding(needs_flush) => match input.as_mut() {
                    None => {
                        if *needs_flush {
                            State::Flushing
                        } else if output.written().is_empty() {
                            // Poll for more data
                            break;
                        } else {
                            return ControlFlow::Break(Ok(()));
                        }
                    }
                    Some(input) => {
                        if input.unwritten().is_empty() {
                            State::Finishing
                        } else {
                            if let Err(err) = encoder.encode(input, output) {
                                self.state = State::Error(AssertUnwindSafe(err));
                                if output.written_len() > 0 {
                                    return ControlFlow::Break(Ok(()));
                                } else {
                                    continue;
                                }
                            }

                            *needs_flush |= !input.written().is_empty();

                            // Poll for more data
                            break;
                        }
                    }
                },

                State::Flushing => match encoder.flush(output) {
                    Ok(true) => {
                        self.state = State::Encoding(false);

                        // Poll for more data
                        break;
                    }
                    Ok(false) => State::Flushing,
                    Err(err) => {
                        self.state = State::Error(AssertUnwindSafe(err));
                        if output.written_len() > 0 {
                            return ControlFlow::Break(Ok(()));
                        } else {
                            continue;
                        }
                    }
                },

                State::Finishing => match encoder.finish(output) {
                    Ok(true) => State::Done,
                    Ok(false) => State::Finishing,
                    Err(err) => {
                        self.state = State::Error(AssertUnwindSafe(err));
                        if output.written_len() > 0 {
                            return ControlFlow::Break(Ok(()));
                        } else {
                            continue;
                        }
                    }
                },

                State::Done => return ControlFlow::Break(Ok(())),

                State::Error(_) => {
                    let State::Error(err) = std::mem::replace(&mut self.state, State::Done) else {
                        unreachable!()
                    };
                    return ControlFlow::Break(Err(err.0));
                }
            };

            if output.has_no_spare_space() {
                return ControlFlow::Break(Ok(()));
            }
        }

        if output.has_no_spare_space() {
            ControlFlow::Break(Ok(()))
        } else {
            ControlFlow::Continue(())
        }
    }
}

macro_rules! impl_encoder {
    () => {
        use crate::generic::bufread::Encoder as GenericEncoder;

        use std::{ops::ControlFlow, task::ready};

        use pin_project_lite::pin_project;

        pin_project! {
            #[derive(Debug)]
            pub struct Encoder<R, E> {
                #[pin]
                reader: R,
                encoder: E,
                inner: GenericEncoder,
            }
        }

        impl<R: AsyncBufRead, E: EncodeV2> Encoder<R, E> {
            pub fn new(reader: R, encoder: E) -> Self {
                Self {
                    reader,
                    encoder,
                    inner: Default::default(),
                }
            }

            pub fn with_capacity(reader: R, encoder: E, _cap: usize) -> Self {
                Self::new(reader, encoder)
            }
        }

        impl<R, E> Encoder<R, E> {
            pub fn get_ref(&self) -> &R {
                &self.reader
            }

            pub fn get_mut(&mut self) -> &mut R {
                &mut self.reader
            }

            pub fn get_pin_mut(self: Pin<&mut Self>) -> Pin<&mut R> {
                self.project().reader
            }

            pub(crate) fn get_encoder_ref(&self) -> &E {
                &self.encoder
            }

            #[allow(dead_code)] // only used by the zstd encoder
            pub(crate) fn get_encoder_mut(&mut self) -> &mut E {
                &mut self.encoder
            }

            pub fn into_inner(self) -> R {
                self.reader
            }
        }

        fn do_poll_read(
            inner: &mut GenericEncoder,
            encoder: &mut dyn EncodeV2,
            mut reader: Pin<&mut dyn AsyncBufRead>,
            cx: &mut Context<'_>,
            output: &mut WriteBuffer<'_>,
        ) -> Poll<Result<()>> {
            if let Some(err) = inner.take_reader_error() {
                return Poll::Ready(Err(err));
            }

            // While encoding, `None` would start a flush, which is only wanted once the reader is
            // pending.
            if inner.has_unfinished_work() {
                if let ControlFlow::Break(res) = inner.do_poll_read(output, encoder, None) {
                    return Poll::Ready(res);
                }
            }

            loop {
                let mut input = match reader.as_mut().poll_fill_buf(cx) {
                    Poll::Pending => None,
                    Poll::Ready(Ok(input)) => Some(PartialBuffer::new(input)),
                    Poll::Ready(Err(err)) => {
                        return Poll::Ready(inner.on_reader_error(err, output))
                    }
                };

                let control_flow = inner.do_poll_read(output, encoder, input.as_mut());

                let is_pending = input.is_none();
                if let Some(input) = input {
                    let len = input.written().len();
                    reader.as_mut().consume(len);
                }

                if let ControlFlow::Break(res) = control_flow {
                    break Poll::Ready(res);
                }

                if is_pending {
                    if output.written().is_empty() {
                        return Poll::Pending;
                    } else {
                        return Poll::Ready(Ok(()));
                    }
                }
            }
        }

        impl<R: AsyncBufRead, E: EncodeV2> Encoder<R, E> {
            fn do_poll_read(
                self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                output: &mut WriteBuffer<'_>,
            ) -> Poll<Result<()>> {
                let this = self.project();

                do_poll_read(this.inner, this.encoder, this.reader, cx, output)
            }
        }
    };
}
pub(crate) use impl_encoder;

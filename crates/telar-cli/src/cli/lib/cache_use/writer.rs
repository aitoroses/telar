use super::DeferReason;

pub(in super::super) trait WriterPin {}

pub(in super::super) trait WriterDomain {
    fn try_pin(&self) -> Result<Box<dyn WriterPin + '_>, DeferReason>;
    fn identity_epoch(&self) -> u64;
}

#[derive(Debug, Clone, Copy, Default)]
pub(in super::super) struct UnprotectedWriterDomain;

impl WriterDomain for UnprotectedWriterDomain {
    fn try_pin(&self) -> Result<Box<dyn WriterPin + '_>, DeferReason> {
        Err(DeferReason::WriterUnavailable(String::from(
            "unprotected source cannot mint scoped writer exclusion",
        )))
    }

    fn identity_epoch(&self) -> u64 {
        0
    }
}

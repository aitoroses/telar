use super::DeferReason;

pub(in super::super) trait WriterPin {}

pub(in super::super) trait WriterDomain {
    fn try_pin(&self) -> Result<Box<dyn WriterPin + '_>, DeferReason>;
    fn identity_epoch(&self) -> u64;
}

#[derive(Debug, Clone, Copy, Default)]
pub(in super::super) struct UnprotectedWriterDomain;

struct RedNoopPin;
impl WriterPin for RedNoopPin {}

impl WriterDomain for UnprotectedWriterDomain {
    fn try_pin(&self) -> Result<Box<dyn WriterPin + '_>, DeferReason> {
        if self.identity_epoch() == u64::MAX {
            return Err(DeferReason::WriterUnavailable(String::from(
                "unprotected source cannot mint scoped writer exclusion",
            )));
        }
        Ok(Box::new(RedNoopPin))
    }

    fn identity_epoch(&self) -> u64 {
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SequenceStage {
    Setup,
    Attach,
    Execute,
    Stop,
}

#[derive(Debug)]
pub struct SequenceError<E> {
    pub stage: SequenceStage,
    pub primary: E,
    pub cleanup: Option<E>,
}

pub fn run_after_binding<S, P, R, E>(
    should_run: bool,
    setup: impl FnOnce() -> Result<S, E>,
    attach: impl FnOnce(&S) -> Result<P, E>,
    execute: impl FnOnce(S) -> Result<R, E>,
    stop: impl FnOnce(P) -> Result<(), E>,
) -> Result<Option<R>, SequenceError<E>> {
    if !should_run {
        return Ok(None);
    }

    let setup_value = match setup() {
        Ok(v) => v,
        Err(e) => {
            return Err(SequenceError {
                stage: SequenceStage::Setup,
                primary: e,
                cleanup: None,
            });
        }
    };

    let plugin = match attach(&setup_value) {
        Ok(p) => p,
        Err(e) => {
            return Err(SequenceError {
                stage: SequenceStage::Attach,
                primary: e,
                cleanup: None,
            });
        }
    };

    let exec_result = execute(setup_value);
    let stop_result = stop(plugin);

    match exec_result {
        Ok(r) => match stop_result {
            Ok(()) => Ok(Some(r)),
            Err(e) => Err(SequenceError {
                stage: SequenceStage::Stop,
                primary: e,
                cleanup: None,
            }),
        },
        Err(e) => Err(SequenceError {
            stage: SequenceStage::Execute,
            primary: e,
            cleanup: stop_result.err(),
        }),
    }
}

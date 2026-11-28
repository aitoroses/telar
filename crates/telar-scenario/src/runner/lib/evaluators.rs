use crate::plugin::PluginHost;
use std::cell::RefCell;
use std::rc::Rc;
use telar_core::protocol::{DataMap, EvaluatorId, data_map_to_value};
use telar_core::world::{CheckEvaluator, Evaluation, EvaluatorError, EvaluatorRegistry};

#[derive(Debug)]
pub struct RunEvaluators {
    std: EvaluatorRegistry,
    plugins: Rc<RefCell<PluginHost>>,
}

impl RunEvaluators {
    #[must_use]
    pub const fn new(std: EvaluatorRegistry, plugins: Rc<RefCell<PluginHost>>) -> Self {
        Self { std, plugins }
    }
}

impl CheckEvaluator for RunEvaluators {
    fn evaluate(&mut self, id: &EvaluatorId, args: &DataMap) -> Result<Evaluation, EvaluatorError> {
        let EvaluatorId::Plugin(name) = id else {
            return self.std.evaluate(id, args);
        };
        let failed = |reason: String| EvaluatorError {
            evaluator: id.clone(),
            reason,
        };
        let answer = self
            .plugins
            .borrow_mut()
            .check(name, &data_map_to_value(args))
            .map_err(|err| failed(err.to_string()))?;
        Ok(if answer.holds {
            Evaluation::pass(answer.evidence)
        } else {
            Evaluation::fail(answer.evidence)
        })
    }
}

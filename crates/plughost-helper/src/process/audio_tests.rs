use super::*;
use plughost_core::render::{AutomationRamp, BlockAutomation};
use plughost_core::{AutomationEvent, ParameterChange, ParameterInfo};

fn parameters() -> Vec<super::super::Parameters> {
    let mut gain = ParameterInfo::new(0, "Gain");
    gain.flags.automatable = true;
    vec![super::super::Parameters::new(vec![gain])]
}

#[test]
fn automation_of_a_slot_the_chain_does_not_have_is_refused_not_indexed() {
    let parameters = parameters();
    let point = |slot| [AutomationEvent::new(slot, ParameterChange::new(0, 0, 0.5))];
    assert_eq!(
        check_automation(&[], &parameters, BlockAutomation::new(&point(0), &[]), 8),
        Ok(())
    );
    for slot in [1, usize::MAX >> 2] {
        assert_eq!(
            check_automation(&[], &parameters, BlockAutomation::new(&point(slot), &[]), 8),
            Err((slot, InputError::Slot))
        );
    }
    let ramp = [AutomationRamp::new(3, 0, 0, 7, 0.0, 1.0)];
    assert_eq!(
        check_automation(&[], &parameters, BlockAutomation::new(&[], &ramp), 8),
        Err((3, InputError::Automation))
    );
}

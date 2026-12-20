use plughost_core::{InputError, NoteParameter, ParameterChange, ParameterInfo};

#[test]
fn a_modulation_takes_an_amount_from_minus_one_to_one_of_a_writable_modulatable_parameter() {
    let mut parameter = ParameterInfo::new(7, "Cutoff");
    let modulation = |amount| ParameterChange::modulation(7, 0, amount);
    assert_eq!(
        parameter.change_value(&modulation(0.5)),
        Err(InputError::NotModulatable { id: 7 })
    );
    parameter.flags.modulatable = true;
    for amount in [-1.0, -0.25, 0.0, 1.0] {
        assert_eq!(parameter.change_value(&modulation(amount)), Ok(amount));
    }
    for amount in [-1.5, 1.5, f64::NAN] {
        assert_eq!(
            parameter.change_value(&modulation(amount)),
            Err(InputError::ParameterValue)
        );
    }
    parameter.flags.read_only = true;
    assert_eq!(
        parameter.change_value(&modulation(0.5)),
        Err(InputError::ReadOnlyParameter { id: 7 })
    );
}

#[test]
fn a_note_parameter_takes_only_the_addresses_its_scope_names() {
    let mut parameter = ParameterInfo::new(7, "Cutoff");
    let by_key = NoteParameter::value(7, 0, 60, 0.5);
    let by_id = by_key.with_note_id(3);
    let modulated = NoteParameter::modulation(7, 0, 60, -0.5);
    for change in [by_key, by_id, modulated] {
        assert_eq!(
            parameter.note_change_value(&change),
            Err(InputError::NotPerNote { id: 7 })
        );
    }
    parameter.flags.note_automation.note_id = true;
    assert_eq!(parameter.note_change_value(&by_id), Ok(0.5));
    assert_eq!(
        parameter.note_change_value(&by_key),
        Err(InputError::NotPerNote { id: 7 })
    );
    // A modulation needs the modulation scope, which is apart from the automation one.
    parameter.flags.note_automation.key = true;
    assert_eq!(parameter.note_change_value(&by_key), Ok(0.5));
    assert_eq!(
        parameter.note_change_value(&modulated),
        Err(InputError::NotPerNote { id: 7 })
    );
    parameter.flags.note_modulation.key = true;
    assert_eq!(parameter.note_change_value(&modulated), Ok(-0.5));
    let mut outside = by_key;
    outside.value = 1.5;
    assert_eq!(
        parameter.note_change_value(&outside),
        Err(InputError::ParameterValue)
    );
    parameter.flags.read_only = true;
    assert_eq!(
        parameter.note_change_value(&by_key),
        Err(InputError::ReadOnlyParameter { id: 7 })
    );
}

use plughost_core::{InputError, ParameterChange, ParameterInfo};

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

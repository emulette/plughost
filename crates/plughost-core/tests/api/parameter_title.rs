use plughost_core::{ParameterInfo, ParameterTitleError};

#[test]
fn a_title_finds_the_parameter_its_id_does_or_fails() {
    let parameters = [
        ParameterInfo::new(7, "Gain"),
        ParameterInfo::new(3, "Mix"),
        ParameterInfo::new(9, "Mix"),
    ];
    let by_title = ParameterInfo::find_by_title(&parameters, "Gain").unwrap();
    let by_id = parameters
        .iter()
        .find(|parameter| parameter.id == 7)
        .unwrap();
    assert_eq!(by_title, by_id);
    assert_eq!(
        ParameterInfo::find_by_title(&parameters, "gain"),
        Err(ParameterTitleError::NotFound)
    );
    assert_eq!(
        ParameterInfo::find_by_title(&parameters, "Mix"),
        Err(ParameterTitleError::Ambiguous { ids: vec![3, 9] })
    );
}

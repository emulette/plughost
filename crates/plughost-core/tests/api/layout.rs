use plughost_core::{ChainLayout, Layout};

#[test]
fn every_layout_reads_back_from_its_name() {
    for layout in Layout::ALL {
        assert_eq!(Layout::from_name(layout.name()), Some(layout));
        assert_eq!(layout.to_string(), layout.name());
    }
    assert_eq!(Layout::Surround51.name(), "surround51");
    assert_eq!(Layout::from_name("5.1"), None);
}

#[test]
fn a_channel_count_takes_the_first_layout_with_it() {
    assert_eq!(Layout::for_channels(0), None);
    assert_eq!(Layout::for_channels(1), Some(Layout::Mono));
    assert_eq!(Layout::for_channels(2), Some(Layout::Stereo));
    assert_eq!(Layout::for_channels(4), Some(Layout::Quad));
    assert_eq!(Layout::for_channels(6), Some(Layout::Surround51));
    assert_eq!(Layout::for_channels(7), Some(Layout::Surround70));
    assert_eq!(Layout::for_channels(8), Some(Layout::Surround71));
    assert_eq!(Layout::for_channels(9), Some(Layout::Ambisonics2));
    assert_eq!(Layout::for_channels(11), Some(Layout::Surround704));
    assert_eq!(Layout::for_channels(13), Some(Layout::Surround706));
    assert_eq!(Layout::for_channels(14), Some(Layout::Surround716));
    assert_eq!(Layout::for_channels(15), Some(Layout::Surround906));
    assert_eq!(Layout::for_channels(16), Some(Layout::Surround916));
    assert_eq!(Layout::for_channels(17), None);
    assert_eq!(Layout::for_channels(36), Some(Layout::Ambisonics5));
    assert_eq!(Layout::for_channels(49), Some(Layout::Ambisonics6));
    assert_eq!(Layout::for_channels(64), Some(Layout::Ambisonics7));
}

#[test]
fn a_widened_chain_changes_layout_at_its_slot_and_keeps_it() {
    let chain = ChainLayout::widened(Layout::Mono, 3, 1, Layout::Stereo);
    assert_eq!(
        chain.outputs,
        [Layout::Mono, Layout::Stereo, Layout::Stereo]
    );
    assert_eq!(chain.input_of(0), Some(Layout::Mono));
    assert_eq!(chain.input_of(1), Some(Layout::Mono));
    assert_eq!(chain.input_of(2), Some(Layout::Stereo));
    assert_eq!(chain.input_of(3), None);

    let past = ChainLayout::widened(Layout::Mono, 2, 2, Layout::Stereo);
    assert_eq!(past, ChainLayout::uniform(Layout::Mono, 2));
    assert_eq!(ChainLayout::uniform(Layout::Stereo, 0).input_of(0), None);
}

use mary::{
    bytecode::encode_script,
    ir::{CallId, ValueType},
    mary_c::{parse_constant_header, parse_scripts, Options},
};

#[test]
fn shared_calendar_macros_preserve_both_encodings_on_every_fomt_target() {
    let header = std::fs::read_to_string("goodies/fomt_constants.mary.h").unwrap();
    for target in [
        "MARY_FOMT_JP",
        "MARY_FOMT_US",
        "MARY_FOMT_EU",
        "MARY_FOMT_DE",
    ] {
        let options = Options::default().define(target).unwrap();
        let definitions = format!("{header}\ntypedef enum CheckedDates {{\nPUMPKIN_INDEX = DATE_PUMPKIN_FESTIVAL,\nSTOCKING_INDEX = DATE_THOMAS_STOCKING_GIFT,\nKAREN_PACKED = BIRTHDAY_KAREN,\nKAREN_ALTERNATE_PACKED = BIRTHDAY_KAREN_ALTERNATE,\n}} CheckedDates;\n");
        let mut scope = parse_constant_header(&definitions, &options).unwrap();
        scope.add_proc("Record".into(), CallId(1), vec![ValueType::Integer; 3]);
        let symbolic = "mary_script(1) void Test(void) { Record(PUMPKIN_INDEX, STOCKING_INDEX, KAREN_PACKED); Record(KAREN_ALTERNATE_PACKED, BIRTHDAY_KAREN, DAY_01); Record(SPECIALDAY_VAN, SPECIALDAY_KAPPA, SPECIALDAY_LOU_OR_RUBY); return; }";
        let literal =
            "mary_script(1) void Test(void) { Record(89, 114, 62); Record(94, 62, 1); Record(76, 76, 76); return; }";
        let a = parse_scripts(symbolic, &options, &scope).unwrap();
        let b = parse_scripts(literal, &options, &scope).unwrap();
        assert_eq!(
            encode_script(&a.scripts[0].2),
            encode_script(&b.scripts[0].2),
            "{target}"
        );
    }
}

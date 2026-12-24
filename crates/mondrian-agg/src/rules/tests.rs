use super::*;

fn test_rules() -> RuleSet {
    RuleSet::parse(include_str!(
        "../../../../mondrian/src/it/java/mondrian/rolap/aggmatcher/TestRule.xml"
    ))
    .unwrap()
}

#[test]
fn real_default_rules_xml_parses_and_matches_java_golden_names() {
    let rules = RuleSet::default_rules().unwrap();
    assert_eq!(rules.tag, "default");
    assert_eq!(rules.rules.len(), 1);
    let rule = rules.selected_rule(None).unwrap();
    for name in [
        "agg_10_FACT_TABLE",
        "AGG_10_FACT_TABLE",
        "agg_this_is_ok_fact_table",
        "AGG_THIS_IS_OK_fact_table",
    ] {
        assert!(rule.matches_table("FACT_TABLE", name).unwrap(), "{name}");
    }
    for name in [
        "FACT_TABLE",
        "agg__FACT_TABLE",
        "agg_FACT_TABLE",
        "FACT_TABLE_agg",
        "agg_10_Mytable",
    ] {
        assert!(!rule.matches_table("FACT_TABLE", name).unwrap(), "{name}");
    }
    assert!(
        rule.fact_count_match
            .matches_fact_count("FACT_COUNT")
            .unwrap()
    );
    assert!(
        !rule
            .fact_count_match
            .matches_fact_count("my_fact_count")
            .unwrap()
    );
    assert!(
        rule.foreign_key_match
            .matches("foo_key", "FOO_KEY")
            .unwrap()
    );
    assert!(
        !rule
            .foreign_key_match
            .matches("foo_key", "my_foo_key")
            .unwrap()
    );
}

#[test]
fn default_level_and_measure_maps_match_java_cases() {
    let rules = RuleSet::default_rules().unwrap();
    let rule = rules.selected_rule(None).unwrap();
    for name in ["days", "time_day_in_year", "time_days"] {
        assert!(
            rule.level_map
                .matches_level(None, "Time", "Day in Year", "days", name)
                .unwrap()
        );
    }
    assert!(
        !rule
            .level_map
            .matches_level(None, "Time", "Day in Year", "days", "DAYS")
            .unwrap()
    );
    for name in ["days", "boo_days", "time_day_in_year", "time_days"] {
        assert!(
            rule.level_map
                .matches_level(Some("boo_"), "Time", "Day in Year", "days", name)
                .unwrap()
        );
    }
    assert!(
        !rule
            .level_map
            .matches_level(Some("boo_"), "Time", "Day in Year", "days", "boo_time_days")
            .unwrap()
    );

    for name in ["total_sales", "sales", "sales_sum"] {
        assert!(
            rule.measure_map
                .matches_measure("Total Sales", "sales", "sum", name)
                .unwrap()
        );
    }
    for name in ["Total Sales", "Total_Sales", "total_sales_sum"] {
        assert!(
            !rule
                .measure_map
                .matches_measure("Total Sales", "sales", "sum", name)
                .unwrap()
        );
    }
}

#[test]
fn basename_post_templates_and_case_modes_match_test_rule_golden_cases() {
    let rules = test_rules();
    let bbbb = rules.rule("bbbb").unwrap();
    assert!(
        bbbb.matches_table("FACT_TABLE", "FACT_TABLE_agg_10")
            .unwrap()
    );
    assert!(
        !bbbb
            .matches_table("FACT_TABLE", "agg_10_FACT_TABLE")
            .unwrap()
    );
    assert!(
        bbbb.fact_count_match
            .matches_fact_count("MY_FACT_COUNT")
            .unwrap()
    );
    assert!(
        !bbbb
            .fact_count_match
            .matches_fact_count("fact_count")
            .unwrap()
    );
    assert!(
        bbbb.foreign_key_match
            .matches("fk_ham_n_eggs", "HAM_N_EGGS_FK")
            .unwrap()
    );
    assert!(
        !bbbb
            .foreign_key_match
            .matches("fk_ham_n_eggs", "ham_n_eggs_fk")
            .unwrap()
    );
    assert!(
        bbbb.level_map
            .matches_level(
                Some("boo_"),
                "Time.Period",
                "Day in Year",
                "days",
                "boo_time_DOT_period_day_SP_in_SP_year_days",
            )
            .unwrap()
    );

    let cccc = rules.rule("cccc").unwrap();
    assert!(
        cccc.fact_count_match
            .matches_fact_count("MY_FACT_COUNT")
            .unwrap()
    );
    assert!(
        !cccc
            .fact_count_match
            .matches_fact_count("my_fact_count")
            .unwrap()
    );
    assert!(
        cccc.matches_table("RF_WAREHOUSE_TABLE", "AGG_10_WAREHOUSE")
            .unwrap()
    );
    assert!(!cccc.matches_table("WAREHOUSE", "AGG_10_WAREHOUSE").unwrap());
    assert!(
        cccc.foreign_key_match
            .matches("fk_toast", "toast_fk")
            .unwrap()
    );
    assert!(
        !cccc
            .foreign_key_match
            .matches("fk_toast", "TOAST_FK")
            .unwrap()
    );
    assert!(
        cccc.foreign_key_match
            .matches("FK_TOAST", "TOAST_FK")
            .unwrap()
    );
    assert!(
        cccc.foreign_key_match
            .matches("FK_ToAsT", "ToAsT_Fk")
            .unwrap()
    );
}

#[test]
fn parser_rejects_unknown_references_and_template_variables() {
    let bad_ref = r#"<AggRules><FactCountMatch id="f"/><AggRule tag="default"><FactCountMatchRef refId="missing"/></AggRule></AggRules>"#;
    assert!(RuleSet::parse(bad_ref).is_err());
    let bad_template = r#"<AggRules><LevelMap id="l"><Regex id="x">${unknown}</Regex></LevelMap><AggRule tag="default"><FactCountMatch id="f"/><ForeignKeyMatch id="k"/><TableMatch id="t" posttemplate="_agg"/><LevelMapRef refId="l"/><MeasureMap id="m"><Regex id="m">${measure_name}</Regex></MeasureMap></AggRule></AggRules>"#;
    assert!(RuleSet::parse(bad_template).is_err());
}

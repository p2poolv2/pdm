use serde_json::Value;

const POOL_DASHBOARD: &str = include_str!("../assets/grafana/pool.json");
const USERS_DASHBOARD: &str = include_str!("../assets/grafana/users.json");

#[test]
fn bundled_dashboards_are_valid_json() {
    let pool: Value = serde_json::from_str(POOL_DASHBOARD).unwrap();
    let users: Value = serde_json::from_str(USERS_DASHBOARD).unwrap();

    assert_eq!(pool["title"], "Pool");
    assert_eq!(users["title"], "Users and Workers");
}

#[test]
fn pool_dashboard_queries_use_appropriate_metrics_and_units() {
    let dashboard: Value = serde_json::from_str(POOL_DASHBOARD).unwrap();
    assert!(!dashboard.to_string().contains("\"data\":"));
    let panels = dashboard["panels"].as_array().unwrap();

    let pool_hashrate = panels.iter().find(|panel| panel["id"] == 1).unwrap();
    assert_eq!(pool_hashrate["fieldConfig"]["defaults"]["unit"], "Hs");
    assert_eq!(
        pool_hashrate["targets"][0]["expr"],
        "rate(sharechain_work_total[5m])"
    );
    assert_eq!(
        pool_hashrate["targets"][1]["expr"],
        "rate(sharechain_work_total[1h])"
    );

    let distribution = panels.iter().find(|panel| panel["id"] == 9).unwrap();
    assert_eq!(distribution["fieldConfig"]["defaults"]["unit"], "Hs");
    assert_eq!(
        distribution["targets"][0]["expr"],
        "sum by (btcshort) (\n  label_replace(\n    rate(worker_shares_valid_total[5m]),\n    \"btcshort\", \"$1...$2\", \"btcaddress\", \"^(....).*(........)$\"\n  )\n)\n"
    );

    let accepted_shares = panels.iter().find(|panel| panel["id"] == 8).unwrap();
    assert_eq!(accepted_shares["title"], "Accepted Shares per Second");
    assert_eq!(accepted_shares["fieldConfig"]["defaults"]["unit"], "cps");
    assert_eq!(
        accepted_shares["targets"][0]["expr"],
        "rate(shares_accepted_total[5m])"
    );

    let active_users = panels.iter().find(|panel| panel["id"] == 6).unwrap();
    assert_eq!(active_users["title"], "Active Users (5m)");
    assert_eq!(
        active_users["targets"][0]["expr"],
        "count((sum by (btcaddress) (rate(worker_shares_valid_total[5m])) > 0))"
    );

    let active_workers = panels.iter().find(|panel| panel["id"] == 7).unwrap();
    assert_eq!(active_workers["title"], "Active Workers (5m)");
    assert_eq!(
        active_workers["targets"][0]["expr"],
        "count((sum by (btcaddress, workername) (rate(worker_shares_valid_total[5m])) > 0))"
    );

    let uptime = panels.iter().find(|panel| panel["id"] == 5).unwrap();
    assert_eq!(uptime["targets"][0]["expr"], "time() - start_time_seconds");
    let best_share = panels.iter().find(|panel| panel["id"] == 4).unwrap();
    assert_eq!(best_share["targets"][0]["expr"], "best_share");
}

#[test]
fn users_dashboard_has_dynamic_selectors_and_expected_metric_units() {
    let dashboard: Value = serde_json::from_str(USERS_DASHBOARD).unwrap();
    let dashboard_text = dashboard.to_string();
    assert!(!dashboard_text.contains("bc1qu784gk8czv5kwm9pwssk53e0q9trpkec85r0t2"));
    assert!(!dashboard_text.contains("\"data\":"));

    let variables = dashboard["templating"]["list"].as_array().unwrap();
    let user_selector = &variables[0];
    assert!(user_selector.get("current").is_none());
    assert_eq!(
        user_selector["query"]["query"],
        "label_values(worker_shares_valid_total,btcaddress)"
    );
    assert_eq!(user_selector["refresh"], 1);
    assert!(user_selector["options"].as_array().unwrap().is_empty());

    let worker_selector = &variables[1];
    assert_eq!(worker_selector["includeAll"], true);
    assert_eq!(worker_selector["multi"], true);
    assert_eq!(
        worker_selector["query"]["query"],
        "label_values(worker_shares_valid_total{btcaddress=\"$user_address\"},workername)"
    );
    assert_eq!(worker_selector["refresh"], 1);
    assert!(worker_selector["options"].as_array().unwrap().is_empty());

    let panels = dashboard["panels"].as_array().unwrap();
    let user_hashrate = panels.iter().find(|panel| panel["id"] == 1).unwrap();
    assert_eq!(user_hashrate["fieldConfig"]["defaults"]["unit"], "Hs");
    assert_eq!(
        user_hashrate["targets"][0]["expr"],
        "sum by(btcaddress) (rate(worker_shares_valid_total{btcaddress=\"$user_address\"}[5m]))"
    );
    assert_eq!(
        user_hashrate["targets"][1]["expr"],
        "sum by(btcaddress) (rate(worker_shares_valid_total{btcaddress=\"$user_address\"}[1h]))"
    );

    let worker_hashrate = panels.iter().find(|panel| panel["id"] == 2).unwrap();
    assert_eq!(worker_hashrate["fieldConfig"]["defaults"]["unit"], "Hs");
    assert_eq!(worker_hashrate["repeat"], "workername");
    assert_eq!(
        worker_hashrate["targets"][0]["expr"],
        "rate(worker_shares_valid_total{btcaddress=\"$user_address\", workername=~\"$workername\"}[5m])"
    );
    assert_eq!(
        worker_hashrate["targets"][1]["expr"],
        "rate(worker_shares_valid_total{btcaddress=\"$user_address\", workername=~\"$workername\"}[1h])"
    );

    let highest_difficulty = panels.iter().find(|panel| panel["id"] == 3).unwrap();
    assert_eq!(
        highest_difficulty["targets"][0]["expr"],
        "worker_best_share_ever{btcaddress=\"$user_address\", workername=~\"$workername\"}"
    );
}

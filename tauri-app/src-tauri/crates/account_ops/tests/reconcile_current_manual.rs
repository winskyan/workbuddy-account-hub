//! 临时验证：reconcile_current_state 对本机真实当前号是否有效。
//! 手动跑：cargo test -p account_ops --test reconcile_current_manual -- --nocapture
use account_ops::{vault_dir, reconcile_current_state, current_account_key, load_states};

#[test]
#[ignore = "依赖本机真实 vault"]
fn reconcile_real_current() {
    let v = vault_dir();
    let k = current_account_key().expect("应有当前登录号");
    println!("cur_key={}", k);
    let before = load_states(&v).get(&k).map(|s| s.state.clone()).unwrap_or_default();
    println!("before={}", before);
    let changed = reconcile_current_state(&v, &k);
    println!("changed={}", changed);
    let after = load_states(&v).get(&k).map(|s| s.state.clone()).unwrap_or_default();
    println!("after={}", after);
    assert_eq!(after, "ok", "当前号应被纠正为 ok");
}

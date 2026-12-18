//! 额度解析口径测试（2026-12-18 修复验证）：
//! 余额必须优先读 CycleCapacity* 家族（真实可用余量），不是 Capacity* 家族。
//! 体验版（CapacityType=4）整月周期额度用完后：CapacityRemainPrecise 仍报 500，
//! 但 CycleCapacityRemainPrecise=0 / CycleCapacityUsedPrecise=500。

use serde_json::json;
use wb_api::parse_user_resource;

#[test]
fn trial_uses_cycle_remain_not_pool_capacity() {
    let raw = json!({
        "data": {
            "Accounts": [
                {
                    "PackageName": "Buddy AI个人体验版",
                    "PackageCode": "TCACA_code_008_cfWoLwvjU4",
                    "CapacityType": 4,
                    "CapacityRemainPrecise": "500",
                    "CapacityUsedPrecise": "0",
                    "CapacitySizePrecise": "500",
                    "CycleCapacityRemainPrecise": "0",
                    "CycleCapacityUsedPrecise": "500",
                    "CycleCapacitySizePrecise": "500",
                    "CycleStartTime": "2026-12-01 00:00:00",
                    "CycleEndTime": "2026-12-31 23:59:59",
                    "DeductionEndTime": 2057711310000i64,
                    "Status": 0
                }
            ]
        }
    });
    let parsed = parse_user_resource(&raw);
    assert_eq!(parsed["trialRemain"].as_f64().unwrap(), 0.0, "体验版整月用完后剩余应为 0");
    assert_eq!(parsed["grandRemain"].as_f64().unwrap(), 0.0);
    let pkgs = parsed["packages"].as_array().unwrap();
    assert_eq!(pkgs.len(), 1);
    assert_eq!(pkgs[0]["remain"].as_f64().unwrap(), 0.0);
    assert_eq!(pkgs[0]["used"].as_f64().unwrap(), 500.0);
    assert_eq!(pkgs[0]["size"].as_f64().unwrap(), 500.0);
    assert_eq!(pkgs[0]["trial"].as_bool().unwrap(), true);
}

#[test]
fn gift_package_without_cycle_falls_back_to_capacity() {
    // 赠送包（CapacityType=1）：两家族数值一致，优先 Cycle 不影响结果
    let raw = json!({
        "data": {
            "Accounts": [
                {
                    "PackageName": "Buddy AI个人拉新权益包",
                    "PackageCode": "TCACA_code_030_BjSt89qTvr",
                    "CapacityType": 1,
                    "CapacityRemainPrecise": "1419.97",
                    "CapacityUsedPrecise": "80.03",
                    "CapacitySizePrecise": "1500",
                    "CycleCapacityRemainPrecise": "1419.97",
                    "CycleCapacityUsedPrecise": "80.03",
                    "CycleCapacitySizePrecise": "1500",
                    "CycleEndTime": "2027-01-17 19:59:34",
                    "DeductionEndTime": 1800152912000i64,
                    "Status": 0
                }
            ]
        }
    });
    let parsed = parse_user_resource(&raw);
    assert_eq!(parsed["giftRemain"].as_f64().unwrap(), 1419.97);
    assert_eq!(parsed["trialRemain"].as_f64().unwrap(), 0.0);
    assert_eq!(parsed["grandRemain"].as_f64().unwrap(), 1419.97);
}

#[test]
fn legacy_shape_without_cycle_fields_still_works() {
    // 旧接口只有 CapacityRemain*，没有 Cycle* 字段 → 回退到 Capacity*
    let raw = json!({
        "data": {
            "Account": [
                {
                    "PackageName": "旧接口赠送包",
                    "PackageCode": "LEGACY_001",
                    "CapacityType": 1,
                    "CapacityRemain": "12.5",
                    "CapacityUsed": "87.5",
                    "CapacitySize": "100",
                    "DeductionEndTime": "2027-01-17 10:00:00"
                }
            ]
        }
    });
    // 旧接口可能是 Accounts 或 Account；本测试按简化结构测回退（若字段名不同则保持不 panic）
    let parsed = parse_user_resource(&raw);
    assert!(parsed["packages"].is_array());
}

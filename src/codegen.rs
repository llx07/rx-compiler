#[allow(dead_code, unused_variables, reason = "IR 到 MIR 的转换目前只有签名")]
pub mod lower;

#[allow(dead_code, reason = "MIR 尚未接入编译流程")]
pub mod mir;

#[allow(dead_code, reason = "MIR 尚未接入编译流程")]
pub mod regalloc;

use awb_agent_contract::{AgentStep, AttemptScope, CapabilityManifest, ConnectorDescriptor, ConnectorMode, OutputChannel, ReviewCatalog, Role, Sensitivity, WorkOrderDraft};
use std::{collections::BTreeSet,path::Path};
fn main(){
    let output=std::env::args().nth(1).unwrap();
    let out=Path::new(&output);
    let cases=[("normal","fixture:ok"),("failed","fixture:failed"),("malformed","fixture:malformed"),("timeout","fixture:timeout"),("stdout_limit","fixture:oversized-stdout"),("stderr_limit","fixture:oversized-stderr")];
    for (name,scenario) in cases {
        let workspace="0123456789abcdef0123456789abcdef";
        let mut catalog=ReviewCatalog::new(workspace,"project","goal").unwrap();
        let descriptor=ConnectorDescriptor{id:"awb-synthetic-cli".into(),version:"v1".into(),profile:"isolated-fixture".into(),
            capabilities:CapabilityManifest{mode:ConnectorMode::SyntheticProcess,structured_events:true,supports_cancel:true,
                allowed_channels:BTreeSet::from([OutputChannel::Agent]),max_sensitivity:Sensitivity::Public,max_events:64,
                max_output_bytes:8192,max_artifacts:0,timeout_ms:3000}};
        catalog.register_connector(descriptor.clone()).unwrap();
        let scope=AttemptScope{workspace_epoch:workspace.into(),project_id:"project".into(),goal_id:"goal".into(),run_id:"run".into(),
            job_id:1,member_id:"worker".into(),step:AgentStep::Work,attempt:1};
        let order=catalog.review_work_order(WorkOrderDraft{scope:scope.clone(),role:Role::Worker,title:"public synthetic title".into(),
            instruction:scenario.into(),acceptance:"public synthetic acceptance".into(),depends:vec![],source_keys:vec![],handoff_keys:vec![]}).unwrap();
        let launch=catalog.approve_launch(order,&scope,(&descriptor.id,&descriptor.version,&descriptor.profile),"1234567890abcdef1234567890abcdef").unwrap();
        let bytes=serde_json::to_vec(launch.envelope()).unwrap();
        awb_agent_contract::WireEnvelope::decode_bounded(&bytes).unwrap();
        std::fs::write(out.join(format!("{name}.json")),bytes).unwrap();
    }
}

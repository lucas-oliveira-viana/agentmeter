fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/agentmeter.ico");
        res.set("ProductName", "AgentMeter");
        res.set("FileDescription", "AgentMeter");
        res.set("InternalName", "agentmeter");
        let _ = res.compile();
    }
}

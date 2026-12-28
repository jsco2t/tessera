use crate::{build, flags, WorkspaceMember};
use anyhow::{anyhow, Context};
use std::path::Path;
use xshell::{cmd, Shell};

pub fn test(sh: &Shell, flags: flags::Test) -> anyhow::Result<()> {
    let err_context = "failed to run task 'test'";

    let _pdo = sh.push_dir(crate::project_root());
    let cargo = crate::cargo().context(err_context)?;
    let host_triple = host_target_triple(sh).context(err_context)?;

    build::build(
        sh,
        flags::Build {
            release: false,
            no_plugins: false,
            plugins_only: true,

            args: vec![],
        },
    )
    .context(err_context)?;

    // Test all plugins in a single invocation so Cargo unifies features and compiles
    // shared crates (e.g. tessera-utils) only once, mirroring how plugins are built.
    {
        let plugin_names: Vec<&str> = crate::workspace_members()
            .iter()
            .filter(|m| m.crate_name.contains("plugins"))
            .map(|m| m.crate_name.rsplit_once('/').unwrap().1)
            .collect();

        if !plugin_names.is_empty() {
            println!();
            let msg = ">> Testing plugins";
            crate::status(msg);
            println!("{}", msg);

            let mut cmd = cmd!(sh, "{cargo} test --target {host_triple}");
            for name in &plugin_names {
                cmd = cmd.args(["-p", name]);
            }
            cmd.arg("--")
                .args(&flags.args)
                .run()
                .context("Failed to run plugin tests")?;
        }
    }

    for WorkspaceMember { crate_name, .. } in crate::workspace_members()
        .iter()
        .filter(|m| !m.crate_name.contains("plugins"))
    {
        let _pd = sh.push_dir(Path::new(crate_name));
        println!();
        let msg = format!(">> Testing '{}'", crate_name);
        crate::status(&msg);
        println!("{}", msg);

        cmd!(sh, "{cargo} test --all-features --")
            .args(&flags.args)
            .run()
            .with_context(|| format!("Failed to run tests for '{}'", crate_name))?;
    }

    println!();
    let msg = ">> Checking the build with the default features";
    crate::status(msg);
    println!("{}", msg);
    cmd!(sh, "{cargo} check --all-targets")
        .run()
        .context("The build with default features does not compile")
}

pub fn host_target_triple(sh: &Shell) -> anyhow::Result<String> {
    let rustc_ver = cmd!(sh, "rustc -vV")
        .read()
        .context("Failed to determine host triple")?;
    let maybe_triple = rustc_ver
        .lines()
        .filter_map(|line| {
            if !line.starts_with("host") {
                return None;
            }
            if let Some((_, triple)) = line.split_once(": ") {
                Some(triple.to_string())
            } else {
                None
            }
        })
        .collect::<Vec<String>>();
    match maybe_triple.len() {
        0 => Err(anyhow!("rustc didn't output the 'host' triple")),
        1 => Ok(maybe_triple.into_iter().next().unwrap()),
        _ => Err(anyhow!(
            "rustc provided multiple host triples: {:?}",
            maybe_triple
        )),
    }
}

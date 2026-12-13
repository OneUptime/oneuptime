//! nginx, configured for the primary host's certificate and reloaded, as
//! `CertificateFetch.js`'s `configurePrimaryHost` has it, and the commands it
//! runs: with this process's own standard output and error, and stopped when
//! they run longer than a minute.

use ou_ingress::nginx::{
    certificate_directive, check_and_reload_arguments, configure_primary_host, ensure_log_files,
    names_certificate, rendering_environment, run_inheriting, run_script, CommandFailure,
    ScriptRun, COMMAND_TIMEOUT,
};
use ou_ingress::Env;

use crate::support::{env_of, script, Ingress, TestResult};

const HOST: &str = "oneuptime.acme.com";

#[tokio::test]
async fn nginx_is_configured_for_the_certificate_once_and_reloaded_only_when_asked() -> TestResult {
    let ingress = Ingress::new()?;
    let env = env_of(&[]);
    let conf = ingress.conf();
    assert!(!names_certificate(&ingress.paths, HOST).await);
    assert_eq!(
        configure_primary_host(&ingress.paths, &env, HOST, false).await,
        Ok(true)
    );
    assert!(names_certificate(&ingress.paths, HOST).await);
    assert_eq!(
        ingress.calls(),
        [
            format!("envsubst {HOST}"),
            format!("nginx -t -c {conf}"),
            format!("nginx -c {conf} -s reload"),
        ]
    );
    // Named, and no reload asked for: nothing runs.
    assert_eq!(
        configure_primary_host(&ingress.paths, &env, HOST, false).await,
        Ok(false)
    );
    // Named, and a reload asked for: checked and reloaded.
    assert_eq!(
        configure_primary_host(&ingress.paths, &env, HOST, true).await,
        Ok(true)
    );
    assert_eq!(ingress.calls().len(), 5);
    // The log files nginx's configuration names are made.
    for name in ["access.log", "error.log"] {
        assert!(ingress.paths.log_directory.join(name).is_file());
    }
    assert_eq!(
        certificate_directive(&ingress.paths, HOST),
        format!(
            "ssl_certificate {}/ServerCerts/{HOST}.crt;",
            ingress.paths.certificates_directory.display()
        )
    );
    assert_eq!(
        check_and_reload_arguments(&ingress.paths),
        [
            vec!["-t".to_string(), "-c".to_string(), conf.clone()],
            vec![
                "-c".to_string(),
                conf,
                "-s".to_string(),
                "reload".to_string()
            ],
        ]
    );
    let rendering = rendering_environment(&env_of(&[("HOST", "x")]), HOST);
    assert_eq!(
        rendering.get("PRIMARY_DOMAIN").map(String::as_str),
        Some(HOST)
    );
    assert_eq!(rendering.get("HOST").map(String::as_str), Some("x"));
    // A configuration that cannot be read names nothing.
    std::fs::remove_file(&ingress.paths.default_conf_path)?;
    assert!(!names_certificate(&ingress.paths, HOST).await);
    Ok(())
}

#[tokio::test]
async fn a_rendering_script_that_fails_says_why_as_exec_file_says_it() -> TestResult {
    let mut ingress = Ingress::new()?;
    let env = env_of(&[]);
    let rendering = ingress.paths.envsubst_script.clone();
    let shown = rendering.display().to_string();
    script(&rendering, "#!/bin/sh\necho 'no template' >&2\nexit 3\n")?;
    assert_eq!(
        configure_primary_host(&ingress.paths, &env, HOST, true).await,
        Err(format!("{shown}  failed: no template"))
    );
    script(&rendering, "#!/bin/sh\nexit 3\n")?;
    assert_eq!(
        configure_primary_host(&ingress.paths, &env, HOST, true).await,
        Err(format!("{shown}  failed: Command failed: {shown}\n"))
    );
    let missing = ingress.directory.path().join("no-such-script.sh");
    ingress.paths.envsubst_script = missing.clone();
    assert_eq!(
        configure_primary_host(&ingress.paths, &env, HOST, true).await,
        Err(format!(
            "{}  failed: spawn {} ENOENT",
            missing.display(),
            missing.display()
        ))
    );
    assert!(ingress.calls().is_empty());
    Ok(())
}

#[tokio::test]
async fn nginx_that_cannot_run_or_is_ended_by_a_signal_says_so() -> TestResult {
    let mut ingress = Ingress::new()?;
    let env = env_of(&[]);
    let conf = ingress.conf();
    script(&ingress.paths.nginx, "#!/bin/sh\nkill -TERM $$\n")?;
    assert_eq!(
        configure_primary_host(&ingress.paths, &env, HOST, true).await,
        Err(format!(
            "nginx -t -c {conf} failed: it exited with signal SIGTERM, and said why above"
        ))
    );
    let missing = ingress.directory.path().join("no-nginx");
    ingress.paths.nginx = missing.clone();
    assert_eq!(
        configure_primary_host(&ingress.paths, &env, HOST, true).await,
        Err(format!(
            "nginx -t -c {conf} failed: spawn {} ENOENT",
            missing.display()
        ))
    );
    assert_eq!(
        run_inheriting(&missing, &[], &env).await,
        Err(CommandFailure::Spawn("ENOENT".to_string()))
    );
    Ok(())
}

#[tokio::test]
async fn log_files_that_cannot_be_made_fail_the_configuration_before_nginx_runs() -> TestResult {
    let mut ingress = Ingress::new()?;
    let not_a_folder = ingress.directory.path().join("not-a-folder");
    std::fs::write(&not_a_folder, "")?;
    ingress.paths.log_directory = not_a_folder.join("log");
    assert_eq!(
        configure_primary_host(&ingress.paths, &env_of(&[]), HOST, true).await,
        Err(format!(
            "ENOTDIR: not a directory, mkdir '{}'",
            ingress.paths.log_directory.display()
        ))
    );
    assert_eq!(ingress.calls(), [format!("envsubst {HOST}")]);
    // A log that is a link to nowhere cannot be opened.
    let mut ingress = Ingress::new()?;
    ingress.paths.log_directory = ingress.directory.path().join("logs");
    std::fs::create_dir(&ingress.paths.log_directory)?;
    let access = ingress.paths.log_directory.join("access.log");
    std::os::unix::fs::symlink(
        ingress.directory.path().join("gone").join("access.log"),
        &access,
    )?;
    assert_eq!(
        ensure_log_files(&ingress.paths).await,
        Err(format!(
            "ENOENT: no such file or directory, open '{}'",
            access.display()
        ))
    );
    // Logs that are there are kept as they are.
    std::fs::remove_file(&access)?;
    std::fs::write(&access, "kept")?;
    assert_eq!(ensure_log_files(&ingress.paths).await, Ok(()));
    assert_eq!(std::fs::read_to_string(&access)?, "kept");
    Ok(())
}

#[tokio::test]
async fn a_script_runs_to_its_end_with_its_output_kept_in_the_environment_it_is_given() -> TestResult
{
    let ingress = Ingress::new()?;
    let probe = ingress.directory.path().join("probe.sh");
    script(
        &probe,
        "#!/bin/sh\necho \"out $PRIMARY_DOMAIN $HOME\"\necho err >&2\nexit 4\n",
    )?;
    let env: Env = [("PRIMARY_DOMAIN".to_string(), HOST.to_string())].into();
    assert_eq!(
        run_script(&probe, &[], &env).await,
        ScriptRun {
            stdout: format!("out {HOST} \n"),
            stderr: "err\n".to_string(),
            failure: Some(CommandFailure::Status(4)),
        }
    );
    script(&probe, "#!/bin/sh\necho \"$1\"\n")?;
    assert_eq!(
        run_script(&probe, &["argument"], &env).await,
        ScriptRun {
            stdout: "argument\n".to_string(),
            stderr: String::new(),
            failure: None,
        }
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_command_that_runs_longer_than_a_minute_is_stopped() -> TestResult {
    let ingress = Ingress::new()?;
    let env = env_of(&[]);
    let slow = ingress.directory.path().join("slow.sh");
    script(&slow, "#!/bin/sh\nexec sleep 30\n")?;
    assert_eq!(COMMAND_TIMEOUT.as_secs(), 60);
    assert_eq!(
        run_script(&slow, &[], &env).await.failure,
        Some(CommandFailure::TimedOut)
    );
    assert_eq!(
        run_inheriting(&slow, &[], &env).await,
        Err(CommandFailure::TimedOut)
    );
    // The configuration already names the certificate: on a clock that
    // moves whenever nothing else can, the script that renders it would
    // time out too.
    std::fs::write(
        &ingress.paths.default_conf_path,
        format!(
            "server {{\n  {}\n}}\n",
            certificate_directive(&ingress.paths, HOST)
        ),
    )?;
    script(&ingress.paths.nginx, "#!/bin/sh\nexec sleep 30\n")?;
    assert_eq!(
        configure_primary_host(&ingress.paths, &env, HOST, true).await,
        Err(format!(
            "nginx -t -c {} failed: it exited with signal SIGTERM, and said why above",
            ingress.conf()
        ))
    );
    Ok(())
}

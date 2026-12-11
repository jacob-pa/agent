use std::collections::HashMap;

type Properties<'a> = HashMap<&'a str, &'a str>;

pub const PROPERTIES: [&str; 15] = [
    "Id",
    "Description",
    "LoadState",
    "UnitFileState",
    "ActiveState",
    "SubState",
    "StateChangeTimestamp",
    "Result",
    "MainPID",
    "ExecMainCode",
    "ExecMainStatus",
    "NRestarts",
    "MemoryCurrent",
    "CPUUsageNSec",
    "TasksCurrent",
];

const LINES: [fn(&Properties) -> Option<String>; 10] = [
    unit, state, loaded, result, main_pid, last_exit, restarts, memory, cpu_time, tasks,
];

pub fn render(service: &str, output: &str) -> String {
    let properties = parse(output);
    if value(&properties, "LoadState") == Some("not-found") {
        return format!("(systemd knows no unit named {service})");
    }
    let lines: Vec<String> = LINES.iter().filter_map(|line| line(&properties)).collect();
    match lines.is_empty() {
        true => format!("(systemctl showed nothing for {service})"),
        false => lines.join("\n") + "\n",
    }
}

fn parse(output: &str) -> Properties<'_> {
    output
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect()
}

fn value<'a>(properties: &Properties<'a>, name: &str) -> Option<&'a str> {
    let value = properties.get(name).copied()?;
    (!value.is_empty() && value != "[not set]").then_some(value)
}

// systemd shows an unknown counter as the largest u64.
fn number(properties: &Properties, name: &str) -> Option<u64> {
    let number = value(properties, name)?.parse().ok()?;
    (number != u64::MAX).then_some(number)
}

fn unit(properties: &Properties) -> Option<String> {
    let id = value(properties, "Id")?;
    match value(properties, "Description") {
        Some(description) if description != id => Some(format!("{id}: {description}")),
        _ => Some(id.to_owned()),
    }
}

fn state(properties: &Properties) -> Option<String> {
    let active = value(properties, "ActiveState")?;
    let sub = suffix(properties, "SubState", |sub| format!(" ({sub})"));
    let since = suffix(properties, "StateChangeTimestamp", |at| {
        format!(" since {at}")
    });
    Some(format!("State: {active}{sub}{since}"))
}

fn loaded(properties: &Properties) -> Option<String> {
    let load = value(properties, "LoadState")?;
    let file = suffix(properties, "UnitFileState", |file| format!(", {file}"));
    Some(format!("Loaded: {load}{file}"))
}

fn suffix(properties: &Properties, name: &str, format: impl Fn(&str) -> String) -> String {
    value(properties, name).map(format).unwrap_or_default()
}

fn result(properties: &Properties) -> Option<String> {
    Some(format!("Result: {}", value(properties, "Result")?))
}

fn main_pid(properties: &Properties) -> Option<String> {
    let pid = number(properties, "MainPID").filter(|&pid| pid != 0)?;
    Some(format!("Main PID: {pid}"))
}

fn last_exit(properties: &Properties) -> Option<String> {
    let status = value(properties, "ExecMainStatus")?;
    let ending = match value(properties, "ExecMainCode")? {
        "0" => return None,
        "1" => format!("exited with status {status}"),
        "2" => format!("was killed by signal {status}"),
        "3" => format!("dumped core on signal {status}"),
        code => format!("ended with code {code}, status {status}"),
    };
    Some(format!("Main process last {ending}"))
}

fn restarts(properties: &Properties) -> Option<String> {
    Some(format!("Restarts: {}", number(properties, "NRestarts")?))
}

fn memory(properties: &Properties) -> Option<String> {
    let bytes = number(properties, "MemoryCurrent")?;
    Some(format!(
        "Memory: {:.1} MiB",
        bytes as f64 / (1024.0 * 1024.0)
    ))
}

fn cpu_time(properties: &Properties) -> Option<String> {
    let nanoseconds = number(properties, "CPUUsageNSec")?;
    Some(format!("CPU time: {:.2} s", nanoseconds as f64 / 1e9))
}

fn tasks(properties: &Properties) -> Option<String> {
    Some(format!("Tasks: {}", number(properties, "TasksCurrent")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNNING: &str = "MainPID=1025\nResult=success\nNRestarts=2\nExecMainCode=0\n\
        ExecMainStatus=0\nMemoryCurrent=5767168\nCPUUsageNSec=154605000\nTasksCurrent=1\n\
        Id=sshd.service\nDescription=OpenSSH server daemon\nLoadState=loaded\n\
        ActiveState=active\nSubState=running\nUnitFileState=enabled\n\
        StateChangeTimestamp=Wed 2026-12-09 10:25:27 GMT\n";

    const UNKNOWN: &str = "MainPID=0\nResult=success\nNRestarts=0\nExecMainCode=0\n\
        ExecMainStatus=0\nMemoryCurrent=[not set]\nCPUUsageNSec=[not set]\n\
        TasksCurrent=[not set]\nId=nope.service\nDescription=nope.service\n\
        LoadState=not-found\nActiveState=inactive\nSubState=dead\nUnitFileState=\n\
        StateChangeTimestamp=\n";

    fn line_of(output: &str) -> String {
        render("web", output).trim_end().to_owned()
    }

    #[test]
    fn a_running_service_is_shown_in_full() {
        assert_eq!(
            render("sshd", RUNNING),
            "sshd.service: OpenSSH server daemon\n\
             State: active (running) since Wed 2026-12-09 10:25:27 GMT\n\
             Loaded: loaded, enabled\n\
             Result: success\n\
             Main PID: 1025\n\
             Restarts: 2\n\
             Memory: 5.5 MiB\n\
             CPU time: 0.15 s\n\
             Tasks: 1\n"
        );
    }

    #[test]
    fn an_unknown_unit_says_so() {
        assert_eq!(
            render("nope", UNKNOWN),
            "(systemd knows no unit named nope)"
        );
    }

    #[test]
    fn no_properties_says_so() {
        assert_eq!(render("web", ""), "(systemctl showed nothing for web)");
    }

    #[test]
    fn a_description_equal_to_the_id_is_not_repeated() {
        assert_eq!(
            line_of("Id=web.service\nDescription=web.service"),
            "web.service"
        );
    }

    #[test]
    fn state_without_sub_state_or_time_stands_alone() {
        assert_eq!(line_of("ActiveState=failed\nSubState=\n"), "State: failed");
    }

    #[test]
    fn a_failed_service_shows_how_it_ended() {
        let output = "ActiveState=failed\nResult=exit-code\nExecMainCode=1\nExecMainStatus=3";
        assert_eq!(
            render("web", output),
            "State: failed\nResult: exit-code\nMain process last exited with status 3\n"
        );
    }

    #[test]
    fn a_killed_process_names_the_signal() {
        assert_eq!(
            line_of("ExecMainCode=2\nExecMainStatus=9"),
            "Main process last was killed by signal 9"
        );
    }

    #[test]
    fn a_core_dump_names_the_signal() {
        assert_eq!(
            line_of("ExecMainCode=3\nExecMainStatus=11"),
            "Main process last dumped core on signal 11"
        );
    }

    #[test]
    fn other_exit_codes_are_shown_raw() {
        assert_eq!(
            line_of("ExecMainCode=4\nExecMainStatus=5"),
            "Main process last ended with code 4, status 5"
        );
    }

    #[test]
    fn an_exit_status_without_its_code_shows_no_exit() {
        assert_eq!(
            render("web", "ExecMainStatus=3"),
            "(systemctl showed nothing for web)"
        );
    }

    #[test]
    fn a_process_that_has_not_ended_shows_no_exit() {
        assert_eq!(
            render("web", "ExecMainCode=0\nExecMainStatus=0"),
            "(systemctl showed nothing for web)"
        );
    }

    #[test]
    fn unknown_counters_are_left_out() {
        let output = format!("Id=web\nMemoryCurrent={}\nTasksCurrent=[not set]", u64::MAX);
        assert_eq!(line_of(&output), "web");
    }

    #[test]
    fn no_main_pid_is_left_out() {
        assert_eq!(line_of("Id=web\nMainPID=0"), "web");
    }

    #[test]
    fn values_holding_equals_signs_are_kept_whole() {
        assert_eq!(line_of("Id=web\nDescription=a=b"), "web: a=b");
    }
}

//! The synthetic server keeps connections alive, and the run checks notice a
//! sample that differs from the model.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
};

use super::server::Behaviour;
use super::*;

const PROJECT_GET: &str = "GET /api/v1/projects/p HTTP/1.1\r\nHost: bench\r\n\r\n";

fn start(behaviour: Behaviour) -> (Server, TcpStream, BufReader<TcpStream>) {
    let server = Server::start(server::World::default(), behaviour);
    let (stream, reader) = connect(&server);
    (server, stream, reader)
}

fn connect(server: &Server) -> (TcpStream, BufReader<TcpStream>) {
    let stream = TcpStream::connect(server.address).unwrap();
    // Only to keep a broken test from hanging.
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let reader = BufReader::new(stream.try_clone().unwrap());
    (stream, reader)
}

/// One response: its head and the body that `Content-Length` announces.
fn response(reader: &mut BufReader<TcpStream>) -> (String, String) {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut head).unwrap(), 0, "closed: {head}");
    }
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (head, String::from_utf8(body).unwrap())
}

fn closed(reader: &mut BufReader<TcpStream>) -> bool {
    // A reset is also the end of the connection.
    reader.read(&mut [0; 1]).map_or(true, |read| read == 0)
}

fn query(body: &str) -> String {
    format!(
        "POST /v1/data_sources/x/query HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn one_connection_serves_requests_with_their_bodies_in_order() {
    let (server, mut stream, mut reader) = start(Behaviour::default());
    // A body that arrives in two parts is read to its announced length.
    let split = query("{\"page_size\":100}");
    let (first, rest) = split.split_at(split.len() - 5);
    stream.write_all(first.as_bytes()).unwrap();
    thread::sleep(Duration::from_millis(20));
    stream.write_all(rest.as_bytes()).unwrap();
    assert!(response(&mut reader).1.contains("\"results\""));
    // Two requests in one write keep their boundary.
    let both = format!("{}{PROJECT_GET}", query("{}"));
    stream.write_all(both.as_bytes()).unwrap();
    assert!(response(&mut reader).1.contains("\"results\""));
    let (head, body) = response(&mut reader);
    assert!(head.starts_with("HTTP/1.1 200"));
    assert!(!head.contains("Connection: close"));
    assert!(body.contains("\"id\""));
    assert_eq!(server.connections(), 1);
    assert_eq!(server.log_len(), 3);
}

#[test]
fn a_request_to_close_ends_the_connection() {
    let (_server, mut stream, mut reader) = start(Behaviour::default());
    let request = PROJECT_GET.replace("Host: bench", "Connection: close");
    stream.write_all(request.as_bytes()).unwrap();
    assert!(response(&mut reader).0.contains("Connection: close"));
    assert!(closed(&mut reader));
}

#[test]
fn an_error_status_keeps_the_connection_and_no_response_closes_it() {
    let fault = |status, skip| Fault {
        endpoint: server::TODOIST_PROJECT.into(),
        status,
        retry_after: (status == 429).then_some(0),
        skip,
        count: 1,
        ..Fault::default()
    };
    let (server, mut stream, mut reader) = start(Behaviour {
        faults: vec![fault(429, 0), fault(0, 0)],
        ..Behaviour::default()
    });
    stream.write_all(PROJECT_GET.as_bytes()).unwrap();
    let (head, _) = response(&mut reader);
    assert!(head.starts_with("HTTP/1.1 429") && head.contains("Retry-After: 0"));
    // The first matching fault is used up, so the second one answers nothing.
    stream.write_all(PROJECT_GET.as_bytes()).unwrap();
    assert!(closed(&mut reader));
    let log = server.log_since(0);
    assert_eq!((log[0].status, log[1].status, log[1].retry), (429, 0, true));
}

#[test]
fn an_idle_connection_is_closed() {
    let (_server, mut stream, mut reader) = start(Behaviour {
        idle_timeout: Some(Duration::from_millis(50)),
        ..Behaviour::default()
    });
    stream.write_all(PROJECT_GET.as_bytes()).unwrap();
    response(&mut reader);
    assert!(closed(&mut reader));
}

#[test]
fn dropping_the_server_ends_idle_and_held_connections() {
    let started = Instant::now();
    let (server, mut idle, mut idle_reader) = start(Behaviour {
        faults: vec![Fault {
            endpoint: server::NOTION_QUERY.into(),
            hold_ms: 60_000,
            count: 1,
            ..Fault::default()
        }],
        ..Behaviour::default()
    });
    idle.write_all(PROJECT_GET.as_bytes()).unwrap();
    response(&mut idle_reader);
    let (mut held, mut held_reader) = connect(&server);
    held.write_all(query("{}").as_bytes()).unwrap();
    // The request is logged before the hold begins.
    while server.log_len() < 2 {
        thread::sleep(Duration::from_millis(1));
    }
    drop(server);
    assert!(closed(&mut idle_reader));
    assert!(closed(&mut held_reader));
    // Far below the hold and the idle timeout, which would otherwise be waited.
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_client_that_disappears_is_quiet_between_requests_and_noticed_within_one() {
    let (server, mut stream, mut reader) = start(Behaviour::default());
    stream.write_all(PROJECT_GET.as_bytes()).unwrap();
    response(&mut reader);
    drop((stream, reader));
    let (mut next, mut next_reader) = connect(&server);
    next.write_all(PROJECT_GET.as_bytes()).unwrap();
    response(&mut next_reader);
    assert_eq!(server.log_since(0).len(), 2);

    // Half a request is a failure of the run.
    let (mut partial, mut partial_reader) = connect(&server);
    partial
        .write_all(b"GET /api/v1/tasks HTTP/1.1\r\n")
        .unwrap();
    partial.shutdown(std::net::Shutdown::Write).unwrap();
    assert!(closed(&mut partial_reader));
    assert!(
        panic::catch_unwind(AssertUnwindSafe(|| server.log_since(0))).is_err(),
        "the truncated request must be reported"
    );
}

/// Run one sample in this process. `faults` are not part of the condition, so the
/// expectation stays the one of an undisturbed run.
fn sample(spec: &Spec, faults: Vec<Fault>) -> (Vec<Step>, Vec<String>) {
    let dataset = data::build(spec);
    let behaviour = Behaviour {
        faults,
        ..spec.behaviour()
    };
    let steps = run_sample(spec, &dataset, behaviour, |server, directory, op| {
        runner::execute(server.address, directory, spec, op)
    });
    let problems = expect::check(spec, &steps).expect("the model covers the condition");
    (steps, problems)
}

/// A Notion completion that stays held behind too many ancestors: nothing to
/// write, and every completed binding is still read.
fn observed() -> Spec {
    Spec {
        complete_notion: 1,
        ancestors: 51,
        ..Spec::default()
    }
}

#[test]
fn the_product_clients_reuse_their_connections() {
    let spec = Spec {
        unchanged: 3,
        completed: 20,
        missing: 3,
        apply_unchanged: true,
        measure_status: true,
        ..observed()
    };
    let (steps, problems) = sample(&spec, Vec::new());
    assert_eq!(problems, Vec::<String>::new());
    for step in &steps[1..] {
        let requests = step.traffic.notion_requests + step.traffic.todoist_requests;
        // 404 answers included, so a missing task does not cost a connection.
        assert!(requests > 25);
        // Reader, Completion Writer and Todoist.
        assert_eq!(step.traffic.connections, 3, "{}", step.kind);
    }
    assert_eq!(steps[0].traffic.connections, 0);
}

#[test]
fn undisturbed_runs_match_the_model_including_intended_stops() {
    let small = Spec {
        courses: 2,
        unchanged: 3,
        completed: 2,
        ..Spec::default()
    };
    let conditions = [
        Spec {
            create: 2,
            update: 2,
            complete_todoist: 1,
            complete_notion: 1,
            ..small.clone()
        },
        Spec {
            create: 1,
            update: 1,
            complete_notion: 1,
            to_notion: false,
            ..small.clone()
        },
        Spec {
            create: 2,
            limit_create: Some(1),
            max_cycles: 2,
            ..small.clone()
        },
        Spec {
            complete_notion: 1,
            ancestors: 2,
            ..small.clone()
        },
        Spec {
            complete_notion: 1,
            ancestors: 51,
            ..small.clone()
        },
        Spec {
            update: 1,
            missing: 2,
            moved: 2,
            unlinked_completed: 2,
            notion_page_size: 3,
            todoist_page_size: 4,
            ..small
        },
    ];
    for spec in conditions {
        let (_, problems) = sample(&spec, Vec::new());
        assert_eq!(problems, Vec::<String>::new(), "{spec:?}");
    }
}

#[test]
fn a_lost_or_failed_request_makes_the_sample_invalid() {
    // Dormant bindings would never reach the injected fault.
    let spec = Spec {
        unchanged: 2,
        completed: 5,
        ..observed()
    };
    // A 404 is no failed response and no retry: only the plan counts show it.
    // A closed connection stands for a request that gets no answer; the product
    // reads again, so the extra request shows it.
    for (status, shown_by) in [(404, "counts"), (0, "todoist requests")] {
        let (_, problems) = sample(
            &spec,
            vec![Fault {
                endpoint: server::TODOIST_TASK.into(),
                status,
                skip: 2,
                count: 1,
                ..Fault::default()
            }],
        );
        assert!(
            problems.iter().any(|problem| problem.contains(shown_by)),
            "{status}: {problems:?}"
        );
    }
}

#[test]
fn the_5e2_conditions_are_all_covered_by_the_model() {
    for (file, count) in [
        ("normal", 48),
        ("stress", 11),
        ("recheck", 8),
        ("compare", 9),
    ] {
        let path = format!(
            "{}/docs/benchmarks/5e-2/{file}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let specs: Vec<Spec> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(specs.len(), count, "{file}");
        for spec in specs {
            assert!(expect::applies(&spec), "{}", spec.name);
        }
    }
}

/// Follow the cursors of one list to the end and return each page.
fn walk(server: &Server, request: impl Fn(Option<&str>) -> String) -> Vec<Vec<Value>> {
    let (mut stream, mut reader) = connect(server);
    let mut pages = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        stream
            .write_all(request(cursor.as_deref()).as_bytes())
            .unwrap();
        let body: Value = serde_json::from_str(&response(&mut reader).1).unwrap();
        pages.push(body["results"].as_array().unwrap().clone());
        cursor = body["next_cursor"].as_str().map(str::to_owned);
        // Notion states `has_more` as well; it must agree with the cursor.
        if let Some(more) = body["has_more"].as_bool() {
            assert_eq!(more, cursor.is_some());
        }
        if cursor.is_none() {
            return pages;
        }
    }
}

fn notion_pages(server: &Server) -> Vec<Vec<Value>> {
    let source = notion_mock::target().assignments_data_source_id;
    walk(server, |cursor| {
        let body = cursor.map_or("{}".into(), |c| format!("{{\"start_cursor\":\"{c}\"}}"));
        format!(
            "POST /v1/data_sources/{source}/query HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    })
}

fn todoist_pages(server: &Server) -> Vec<Vec<Value>> {
    walk(server, |cursor| {
        let query = cursor.map_or(String::new(), |c| format!("?cursor={c}"));
        format!("GET /api/v1/tasks{query} HTTP/1.1\r\n\r\n")
    })
}

#[test]
fn lists_keep_order_and_boundaries_and_show_the_current_state() {
    for (rows, size) in [
        (0, 3),
        (1, 3),
        (3, 3),
        (4, 3),
        (9, 3),
        (10, 3),
        (5, 1),
        (7, 100),
    ] {
        let dataset = data::build(&Spec {
            unchanged: rows,
            // Completed tasks are not in the active list.
            completed: 2,
            ..Spec::default()
        });
        let server = Server::start(
            dataset.world.clone(),
            Behaviour {
                notion_page_size: size,
                todoist_page_size: size,
                ..Behaviour::default()
            },
        );
        let check = |server: &Server| {
            let world = server.world();
            let all: Vec<Value> = world.pages.values().cloned().collect();
            let active: Vec<Value> = world
                .tasks
                .values()
                .filter(|task| task["checked"] == false)
                .cloned()
                .collect();
            for (pages, wanted) in [(notion_pages(server), all), (todoist_pages(server), active)] {
                // Full pages, no empty page after them, one page for nothing.
                assert_eq!(pages.len(), wanted.len().div_ceil(size).max(1));
                for page in &pages[..pages.len() - 1] {
                    assert_eq!(page.len(), size);
                }
                assert_eq!(pages.concat(), wanted, "{rows} rows of {size}");
            }
        };
        check(&server);
        // The next request shows a change; nothing is kept from the last one.
        server.edit(|world| {
            for page in world.pages.values_mut() {
                page["last_edited_time"] = json!("2026-11-30T00:00:00.000Z");
            }
            for task in world.tasks.values_mut() {
                task["content"] = json!("changed");
            }
            let first = world.pages.values().next().unwrap().clone();
            world.pages.insert("~added-last".into(), first);
        });
        check(&server);
    }
}

#[test]
fn an_external_change_invalidates_the_reviewed_plan() {
    let spec = Spec {
        courses: 2,
        unchanged: 3,
        completed: 2,
        create: 1,
        ..Spec::default()
    };
    let dataset = data::build(&spec);
    let server = Server::start(dataset.world.clone(), spec.behaviour());
    let step = |op: &Op| {
        let start = server.log_len();
        let outcome = runner::execute(server.address, dataset.directory.path(), &spec, op);
        (outcome, Traffic::of(&server.log_since(start)))
    };
    let (reviewed, _) = step(&Op::Preview);
    // The title of an owned task changes after the review.
    server.edit(|world| {
        let task = world
            .tasks
            .values_mut()
            .find(|task| task["checked"] == false)
            .unwrap();
        task["content"] = json!("edited elsewhere");
    });
    let (applied, traffic) = step(&Op::Apply {
        hash: reviewed.hash.clone().unwrap(),
    });
    assert_eq!(applied.block.as_deref(), Some("PlanChanged"));
    assert_eq!((traffic.writes_arrived, traffic.writes_applied), (0, 0));
    let (again, _) = step(&Op::Preview);
    assert_ne!(again.hash, reviewed.hash);
    // The change made elsewhere is not overwritten.
    assert_eq!((again.counts["create"], again.counts["held"]), (1, 1));
}

use std::collections::BTreeMap;
use std::path::Path;

use super::*;
use crate::testing::TempDir;

const GRADLE_XML: &str = r#"<component name="ProjectRunConfigurationManager">
  <configuration default="false" name="All tests" type="GradleRunConfiguration" factoryName="Gradle">
    <ExternalSystemSettings>
      <option name="externalProjectPath" value="$PROJECT_DIR$" />
      <option name="scriptParameters" value="--info -Penv=dev" />
      <option name="taskNames">
        <list>
          <option value="test" />
          <option value=":app:check" />
        </list>
      </option>
    </ExternalSystemSettings>
  </configuration>
</component>"#;

const APPLICATION_XML: &str = r#"<component name="ProjectRunConfigurationManager">
  <configuration name="LauncherKt" type="JetRunConfigurationType">
    <option name="MAIN_CLASS_NAME" value="LauncherKt" />
    <module name="timesheeter.main" />
    <option name="VM_PARAMETERS" value="-ea -Dfoo=bar" />
    <option name="PROGRAM_PARAMETERS" value="--port 80" />
    <option name="WORKING_DIRECTORY" value="$PROJECT_DIR$/server" />
    <envs>
      <env name="DEBUG" value="1" />
    </envs>
  </configuration>
</component>"#;

const TEST_XML: &str = r#"<component name="ProjectRunConfigurationManager">
  <configuration name="My test" type="JUnit" factoryName="JUnit">
    <option name="MAIN_CLASS_NAME" value="shop.MyTest" />
    <option name="METHOD_NAME" value="works" />
    <option name="TEST_OBJECT" value="METHOD" />
    <module name="shop.app.main" />
  </configuration>
</component>"#;

const NPM_XML: &str = r#"<component name="ProjectRunConfigurationManager">
  <configuration default="false" name="Test UI" type="js.build_tools.npm">
    <package-json value="$PROJECT_DIR$/ui/package.json" />
    <command value="run" />
    <scripts>
      <script value="test:dev" />
    </scripts>
  </configuration>
</component>"#;

fn configuration(name: &str, kind: Kind) -> Configuration {
    Configuration {
        name: name.to_string(),
        kind,
        working_directory: None,
        env: BTreeMap::new(),
    }
}

fn names(found: &[Configuration]) -> Vec<&str> {
    found
        .iter()
        .map(|configuration| configuration.name.as_str())
        .collect()
}

#[test]
fn reads_the_configurations_of_the_repository() {
    let dir = TempDir::new("run-read");
    dir.write(
        ".shepherd/run/Run app.json",
        r#"{"type": "application", "main_class": "shop.MainKt", "arguments": ["--port", "80"]}"#,
    );
    dir.write(
        ".shepherd/run/All tests.json",
        r#"{"type": "gradle", "tasks": ["test"]}"#,
    );
    dir.write(".shepherd/run/broken.json", "{not json");

    let found = Configuration::load(dir.path());
    assert_eq!(names(&found), ["All tests", "Run app"]);
    assert_eq!(
        found[0].kind,
        Kind::Gradle {
            tasks: vec!["test".to_string()],
            arguments: Vec::new(),
        }
    );
    assert_eq!(
        found[1].kind,
        Kind::Application {
            main_class: "shop.MainKt".to_string(),
            module: None,
            arguments: vec!["--port".to_string(), "80".to_string()],
            vm_options: Vec::new(),
        }
    );
}

#[test]
fn writes_a_configuration_as_plain_json_named_after_it() {
    let dir = TempDir::new("run-save");
    let configuration = configuration(
        "My test",
        Kind::Test {
            class: "shop.MyTest".to_string(),
            method: Some("works".to_string()),
            module: Some("app".to_string()),
        },
    );
    let path = configuration.save(dir.path()).unwrap();
    assert_eq!(path, dir.path().join(".shepherd/run/My test.json"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("<configuration"));
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["type"], "test");
    assert_eq!(value["class"], "shop.MyTest");
    assert_eq!(value["method"], "works");
    assert_eq!(value["module"], "app");
    assert!(value.get("name").is_none());

    let found = Configuration::load(dir.path());
    assert_eq!(found, [configuration]);
}

#[test]
fn imports_gradle_configurations_from_the_idea_directory() {
    let dir = TempDir::new("run-idea-gradle");
    dir.write(".idea/runConfigurations/All_tests.xml", GRADLE_XML);
    let found = Configuration::load(dir.path());
    assert_eq!(names(&found), ["All tests"]);
    assert_eq!(
        found[0].kind,
        Kind::Gradle {
            tasks: vec!["test".to_string(), ":app:check".to_string()],
            arguments: vec!["--info".to_string(), "-Penv=dev".to_string()],
        }
    );
    assert_eq!(found[0].working_directory.as_deref(), Some("$PROJECT_DIR$"));
}

#[test]
fn imports_application_configurations_from_the_idea_directory() {
    let dir = TempDir::new("run-idea-application");
    dir.write(
        "settings.gradle.kts",
        "rootProject.name = \"timesheeter\"\n",
    );
    dir.write(".idea/runConfigurations/LauncherKt.xml", APPLICATION_XML);
    let found = Configuration::load(dir.path());
    assert_eq!(
        found[0].kind,
        Kind::Application {
            main_class: "LauncherKt".to_string(),
            module: None,
            arguments: vec!["--port".to_string(), "80".to_string()],
            vm_options: vec!["-ea".to_string(), "-Dfoo=bar".to_string()],
        }
    );
    assert_eq!(
        found[0].working_directory.as_deref(),
        Some("$PROJECT_DIR$/server")
    );
    assert_eq!(found[0].env.get("DEBUG").map(String::as_str), Some("1"));
}

#[test]
fn imports_test_configurations_from_the_idea_directory() {
    let dir = TempDir::new("run-idea-test");
    dir.write("settings.gradle.kts", "rootProject.name = \"shop\"\n");
    dir.write(".idea/runConfigurations/My_test.xml", TEST_XML);
    let found = Configuration::load(dir.path());
    assert_eq!(
        found[0].kind,
        Kind::Test {
            class: "shop.MyTest".to_string(),
            method: Some("works".to_string()),
            module: Some(":app".to_string()),
        }
    );
}

#[test]
fn imports_npm_configurations_as_commands_in_their_package_directory() {
    let dir = TempDir::new("run-idea-npm");
    dir.write(".idea/runConfigurations/Test_UI.xml", NPM_XML);
    let found = Configuration::load(dir.path());
    assert_eq!(
        found[0].kind,
        Kind::Command {
            program: "npm".to_string(),
            arguments: vec!["run".to_string(), "test:dev".to_string()],
        }
    );
    assert_eq!(
        found[0].working_directory.as_deref(),
        Some("$PROJECT_DIR$/ui")
    );
}

#[test]
fn reads_configurations_from_the_run_directory_too() {
    let dir = TempDir::new("run-idea-run");
    dir.write(".run/LauncherKt.run.xml", APPLICATION_XML);
    let found = Configuration::load(dir.path());
    assert_eq!(names(&found), ["LauncherKt"]);
}

#[test]
fn our_configuration_wins_over_an_imported_one_of_the_same_name() {
    let dir = TempDir::new("run-shadow");
    dir.write(".idea/runConfigurations/All_tests.xml", GRADLE_XML);
    dir.write(
        ".shepherd/run/All tests.json",
        r#"{"type": "test", "class": "shop.MyTest"}"#,
    );
    let found = Configuration::load(dir.path());
    assert_eq!(names(&found), ["All tests"]);
    assert_eq!(
        found[0].kind,
        Kind::Test {
            class: "shop.MyTest".to_string(),
            method: None,
            module: None,
        }
    );
}

#[test]
fn ignores_intellij_configurations_it_cannot_run() {
    let dir = TempDir::new("run-idea-unknown");
    dir.write(
        ".idea/runConfigurations/Docker.xml",
        r#"<component name="ProjectRunConfigurationManager">
  <configuration name="Docker" type="docker-deploy" />
</component>"#,
    );
    assert!(Configuration::load(dir.path()).is_empty());
}

#[test]
fn runs_gradle_tasks_with_the_wrapper() {
    let dir = TempDir::new("run-launch-gradle");
    dir.write("gradlew", "#!/bin/sh\n");
    let mut configuration = configuration(
        "All tests",
        Kind::Gradle {
            tasks: vec!["test".to_string()],
            arguments: vec!["--info".to_string()],
        },
    );
    configuration.working_directory = Some("$PROJECT_DIR$/server".to_string());
    let launch = configuration.launch(dir.path()).unwrap();
    assert_eq!(
        launch.program,
        dir.path().join("gradlew").display().to_string()
    );
    assert_eq!(launch.arguments[0], "--init-script");
    assert!(Path::new(&launch.arguments[1]).is_file());
    assert_eq!(&launch.arguments[2..], ["--info", "test"]);
    assert_eq!(launch.directory, dir.path().join("server"));
}

#[test]
fn runs_gradle_from_the_path_when_the_project_has_no_wrapper() {
    let dir = TempDir::new("run-launch-gradle-path");
    let configuration = configuration(
        "All tests",
        Kind::Gradle {
            tasks: vec!["test".to_string()],
            arguments: Vec::new(),
        },
    );
    assert_eq!(configuration.launch(dir.path()).unwrap().program, "gradle");
}

#[test]
fn runs_a_test_by_class_or_method() {
    let dir = TempDir::new("run-launch-test");
    let by_class = configuration(
        "Test",
        Kind::Test {
            class: "shop.MyTest".to_string(),
            method: None,
            module: None,
        },
    );
    assert_eq!(
        &by_class.launch(dir.path()).unwrap().arguments[2..],
        ["test", "--tests", "shop.MyTest"]
    );
    let by_method = configuration(
        "Test",
        Kind::Test {
            class: "shop.MyTest".to_string(),
            method: Some("works".to_string()),
            module: Some(":app".to_string()),
        },
    );
    assert_eq!(
        &by_method.launch(dir.path()).unwrap().arguments[2..],
        [":app:test", "--tests", "shop.MyTest.works"]
    );
}

#[test]
fn runs_an_application_through_gradle_with_the_main_class() {
    let dir = TempDir::new("run-launch-application");
    let configuration = configuration(
        "LauncherKt",
        Kind::Application {
            main_class: "LauncherKt".to_string(),
            module: Some(":app".to_string()),
            arguments: vec!["--port".to_string(), "80".to_string()],
            vm_options: vec!["-ea".to_string()],
        },
    );
    let launch = configuration.launch(dir.path()).unwrap();
    assert_eq!(launch.arguments[0], "--init-script");
    assert!(Path::new(&launch.arguments[1]).is_file());
    assert_eq!(launch.arguments[2], ":app:shepherdRun");
    let run: serde_json::Value = serde_json::from_str(&launch.env["SHEPHERD_RUN"]).unwrap();
    assert_eq!(run["main"], "LauncherKt");
    assert_eq!(run["args"], serde_json::json!(["--port", "80"]));
    assert_eq!(run["vm"], serde_json::json!(["-ea"]));
}

#[test]
fn runs_a_command_in_its_working_directory_with_its_environment() {
    let dir = TempDir::new("run-launch-command");
    let mut configuration = configuration(
        "Start UI",
        Kind::Command {
            program: "npm".to_string(),
            arguments: vec!["start".to_string()],
        },
    );
    configuration.working_directory = Some("$PROJECT_DIR$/ui".to_string());
    configuration
        .env
        .insert("PORT".to_string(), "3000".to_string());
    let launch = configuration.launch(dir.path()).unwrap();
    assert_eq!(launch.program, "npm");
    assert_eq!(launch.arguments, ["start"]);
    assert_eq!(launch.directory, dir.path().join("ui"));
    assert_eq!(launch.env.get("PORT").map(String::as_str), Some("3000"));
}

#[test]
fn finds_the_failures_of_a_test_run_and_where_they_are() {
    let screen = "\
> Task :test FAILED

MyTest > works() FAILED
    java.lang.AssertionError at MyTest.kt:12

3 tests completed, 1 failed
    at shop.MyTest.works(MyTest.kt:12)
    at kotlin.test.DefaultAsserter.fail(DefaultAsserter.kt:16)
";
    let files = vec![
        "src/test/kotlin/shop/MyTest.kt".to_string(),
        "src/main/kotlin/shop/Main.kt".to_string(),
    ];
    let found = failures(screen, &files);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, "src/test/kotlin/shop/MyTest.kt");
    assert_eq!(found[0].line, 12);
    assert_eq!(found[0].label, "java.lang.AssertionError at MyTest.kt:12");
}

#[test]
fn does_not_take_mentions_of_files_that_are_not_there_for_a_failure() {
    let screen = "at OtherTest.kt:3: warning";
    assert!(failures(screen, &["src/MyTest.kt".to_string()]).is_empty());
}

use crate::cross_harness::install::install_skills;
use crate::cross_harness::{InstallSkillsArgs, SkillHarness};
use std::fs;
#[test]
fn skills_preserve_foreign_directories_and_copy_to_targets() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let skill = source.join("example");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "---\nname: example\n---\ncontent").unwrap();
    let foreign = temp.path().join(".claude/skills/example");
    fs::create_dir_all(&foreign).unwrap();
    fs::write(foreign.join("SKILL.md"), "foreign").unwrap();
    let args = InstallSkillsArgs {
        harness: SkillHarness::All,
        project: Some(temp.path().into()),
        user: false,
        source: Some(source),
        dry_run: false,
    };
    install_skills(&args, temp.path()).unwrap();
    assert_eq!(
        fs::read_to_string(foreign.join("SKILL.md")).unwrap(),
        "foreign"
    );
    assert!(
        temp.path()
            .join(".opencode/skills/example/.memento-skill")
            .is_file()
    );
    assert!(
        temp.path()
            .join(".agents/skills/example/.memento-skill")
            .is_file()
    );
    fs::write(skill.join("SKILL.md"), "updated").unwrap();
    install_skills(&args, temp.path()).unwrap();
    assert_eq!(
        fs::read_to_string(temp.path().join(".agents/skills/example/SKILL.md")).unwrap(),
        "updated"
    );
}

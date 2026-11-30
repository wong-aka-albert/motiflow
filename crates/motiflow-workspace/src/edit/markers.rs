//! 段落 / 和弦标记的纯编辑。
//!
//! 这两样都**不进音频**（`ChangeSet::sections` / `chords`），但它们是工程数据、
//! 要占撤销、要存盘，所以照样走 `Session::apply`。

use motiflow_core::project::Project;
use motiflow_core::time::Tick;

use super::{ChangeSet, EditError};

/// 在 `at` 处切一刀新建段落，返回它的下标。
pub fn add_section(p: &mut Project, at: Tick, name: &str) -> Result<(usize, ChangeSet), EditError> {
    let index = p
        .add_section(at, name)
        .ok_or(EditError::AddSectionRejected)?;
    Ok((
        index,
        ChangeSet {
            sections: true,
            ..Default::default()
        },
    ))
}

/// 像 Studio One 的 Paint 工具一样，按拖出的范围定义段落。
/// 覆盖到的旧段落会被截断/拆分，不覆盖的段落保持原长度。
pub fn add_section_span(
    p: &mut Project,
    at: Tick,
    length: Tick,
    name: &str,
) -> Result<(usize, ChangeSet), EditError> {
    let index = p
        .add_section_span(at, length, name)
        .ok_or(EditError::AddSectionRejected)?;
    Ok((
        index,
        ChangeSet {
            sections: true,
            ..Default::default()
        },
    ))
}

/// 删掉一个段落标记。
pub fn remove_section(p: &mut Project, index: usize) -> Result<ChangeSet, EditError> {
    if !p.remove_section(index) {
        return Err(EditError::SectionMissing(index));
    }
    Ok(ChangeSet {
        sections: true,
        ..Default::default()
    })
}

/// 段落改名。名字没变就是空改动。
pub fn rename_section(p: &mut Project, index: usize, name: &str) -> Result<ChangeSet, EditError> {
    let Some(section) = p.sections.get_mut(index) else {
        return Err(EditError::SectionMissing(index));
    };
    if section.name == name {
        return Ok(ChangeSet::default());
    }
    section.name = name.to_owned();
    Ok(ChangeSet {
        sections: true,
        ..Default::default()
    })
}

/// 在 `at` 处放一个和弦块（长度 `length`），返回它的下标。
pub fn add_chord(
    p: &mut Project,
    at: Tick,
    length: Tick,
    symbol: &str,
) -> Result<(usize, ChangeSet), EditError> {
    let index = p
        .add_chord(at, length, symbol)
        .ok_or(EditError::AddChordRejected)?;
    Ok((
        index,
        ChangeSet {
            chords: true,
            ..Default::default()
        },
    ))
}

/// 删掉一个和弦标记。
pub fn remove_chord(p: &mut Project, index: usize) -> Result<ChangeSet, EditError> {
    if !p.remove_chord(index) {
        return Err(EditError::ChordMissing(index));
    }
    Ok(ChangeSet {
        chords: true,
        ..Default::default()
    })
}

/// 改和弦符号。符号没变就是空改动。
pub fn rename_chord(p: &mut Project, index: usize, symbol: &str) -> Result<ChangeSet, EditError> {
    let Some(chord) = p.chords.get_mut(index) else {
        return Err(EditError::ChordMissing(index));
    };
    if chord.symbol == symbol {
        return Ok(ChangeSet::default());
    }
    chord.symbol = symbol.to_owned();
    Ok(ChangeSet {
        chords: true,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::project::Project;
    use motiflow_core::time::{PPQ, TimeSignature};

    fn project() -> Project {
        Project::new(120.0, TimeSignature::new(4, 4), 8)
    }

    fn bar(index: i64) -> Tick {
        Tick(index * 4 * PPQ)
    }

    #[test]
    fn adding_a_section_reports_sections() {
        let mut project = project();

        let (index, changes) = add_section(&mut project, bar(2), "副歌").unwrap();
        assert!(changes.sections);

        assert_eq!(project.sections[index].name, "副歌");
    }

    #[test]
    fn painting_over_the_same_start_replaces_the_section() {
        let mut project = project();
        add_section(&mut project, bar(2), "主歌").unwrap();

        let (index, _) = add_section(&mut project, bar(2), "副歌").unwrap();
        assert_eq!(project.sections[index].name, "副歌");
        assert_eq!(project.sections.len(), 1, "同一范围被新段落取代，不叠块");
    }

    #[test]
    fn removing_a_missing_section_errors() {
        let mut project = project();
        let before = project.clone();
        assert_eq!(
            remove_section(&mut project, 3).unwrap_err(),
            EditError::SectionMissing(3)
        );
        assert_eq!(project, before);
    }

    #[test]
    fn renaming_a_section_reports_the_fact_once() {
        let mut project = project();
        let (index, _) = add_section(&mut project, bar(2), "主歌").unwrap();

        let changes = rename_section(&mut project, index, "副歌").unwrap();
        assert!(changes.sections && !changes.chords);
        assert_eq!(project.sections[index].name, "副歌");

        // 再改成同样的名字：空改动，不白占一层撤销。
        assert!(
            rename_section(&mut project, index, "副歌")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn chords_use_the_same_shape() {
        let mut project = project();

        let (index, first) = add_chord(&mut project, bar(1), Tick(4 * PPQ), "Am7").unwrap();
        assert!(first.chords);
        let changes = rename_chord(&mut project, index, "Fmaj7").unwrap();

        assert!(changes.chords && !changes.sections);
        assert_eq!(project.chords[index].symbol, "Fmaj7");
        assert!(remove_chord(&mut project, index).unwrap().chords);
        assert!(project.chords.is_empty());
    }

    #[test]
    fn an_overlapping_chord_is_rejected() {
        let mut project = project();
        add_chord(&mut project, bar(1), Tick(4 * PPQ), "Am7").unwrap();
        let before = project.clone();

        assert_eq!(
            add_chord(&mut project, bar(1), Tick(4 * PPQ), "C").unwrap_err(),
            EditError::AddChordRejected
        );
        assert_eq!(project, before);
    }

    #[test]
    fn renaming_a_missing_chord_errors() {
        let mut project = project();
        assert_eq!(
            rename_chord(&mut project, 0, "C").unwrap_err(),
            EditError::ChordMissing(0)
        );
    }
}

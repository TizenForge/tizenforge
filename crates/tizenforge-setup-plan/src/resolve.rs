//! Flow selection, feature and dependency resolution, and condition checks.

use crate::error::{ExecutorError, PlanError};
use crate::executor::DeviceInfo;
use crate::model::{Compatibility, Condition, Feature, Flow, PackageFact, Plan, compare_versions};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The selected features and the packages that they need, including dependencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub selected_features: BTreeSet<String>,
    pub needed_packages: BTreeSet<String>,
}

/// True when the Tizen range and architecture of a flow or package apply to the device.
pub fn compatibility_matches(compatibility: &Compatibility, device: &DeviceInfo) -> Result<bool, PlanError> {
    if compare_versions(&device.tizen_version, &compatibility.min_tizen)? == Ordering::Less {
        return Ok(false);
    }
    if let Some(max) = &compatibility.max_tizen_exclusive
        && compare_versions(&device.tizen_version, max)? != Ordering::Less
    {
        return Ok(false);
    }
    let architecture_matches = compatibility.architectures.is_empty()
        || compatibility.architectures.iter().any(|architecture| architecture == &device.architecture);
    Ok(architecture_matches)
}

/// Selects the one flow whose Tizen range and architecture include the device.
pub fn select_flow<'a>(plan: &'a Plan, device: &DeviceInfo) -> Result<&'a Flow, ExecutorError> {
    let mut matching = Vec::new();
    for flow in &plan.flows {
        if compatibility_matches(&flow.compatibility, device)? {
            matching.push(flow);
        }
    }
    match matching.as_slice() {
        [flow] => Ok(flow),
        [] => Err(ExecutorError::IncompatibleDevice {
            message: format!("no flow supports Tizen {} on {}", device.tizen_version, device.architecture),
        }),
        _ => Err(ExecutorError::IncompatibleDevice {
            message: format!(
                "more than one flow supports Tizen {} on {}: {}",
                device.tizen_version,
                device.architecture,
                matching.iter().map(|flow| flow.id.as_str()).collect::<Vec<_>>().join(", ")
            ),
        }),
    }
}

enum Work {
    Feature(String),
    Package(String),
}

/// Resolves selected features to their feature closure and package dependency closure.
/// It checks requirements, conflicts and Tizen/architecture compatibility of the packages.
pub fn resolve(plan: &Plan, flow: &Flow, device: &DeviceInfo, selection: Option<&[String]>) -> Result<Resolution, ExecutorError> {
    let packages: BTreeMap<&str, &PackageFact> = plan.packages.iter().map(|package| (package.name.as_str(), package)).collect();
    let features: BTreeMap<&str, &Feature> = plan.features.iter().map(|feature| (feature.id.as_str(), feature)).collect();

    let initial = match selection {
        Some(names) => names.to_vec(),
        None => flow.default_features.clone(),
    };
    let mut queue: VecDeque<Work> = initial.into_iter().map(Work::Feature).collect();
    let mut selected_features = BTreeSet::new();
    let mut needed_packages = BTreeSet::new();

    loop {
        while let Some(work) = queue.pop_front() {
            match work {
                Work::Feature(id) => {
                    if selected_features.contains(&id) {
                        continue;
                    }
                    let feature = features.get(id.as_str()).ok_or_else(|| ExecutorError::UnknownFeature { feature: id.clone() })?;
                    selected_features.insert(id.clone());
                    for include in &feature.includes {
                        queue.push_back(Work::Feature(include.clone()));
                    }
                    for package in &feature.packages {
                        queue.push_back(Work::Package(package.clone()));
                    }
                    for requirement in &feature.requires {
                        if features.contains_key(requirement.as_str()) {
                            queue.push_back(Work::Feature(requirement.clone()));
                        } else if packages.contains_key(requirement.as_str()) {
                            queue.push_back(Work::Package(requirement.clone()));
                        } else {
                            return Err(ExecutorError::UnknownRequirement {
                                owner: format!("feature {id}"),
                                requirement: requirement.clone(),
                            });
                        }
                    }
                }
                Work::Package(name) => {
                    if needed_packages.contains(&name) {
                        continue;
                    }
                    let package = packages.get(name.as_str()).ok_or_else(|| ExecutorError::UnknownPackage { package: name.clone() })?;
                    needed_packages.insert(name.clone());
                    for requirement in &package.requires {
                        if !packages.contains_key(requirement.as_str()) {
                            return Err(ExecutorError::UnknownRequirement {
                                owner: format!("package {name}"),
                                requirement: requirement.clone(),
                            });
                        }
                        queue.push_back(Work::Package(requirement.clone()));
                    }
                }
            }
        }

        let mut added = false;
        let names: Vec<String> = needed_packages.iter().cloned().collect();
        for name in names {
            let package = packages[name.as_str()];
            if package.requires_any.is_empty() {
                continue;
            }
            let chosen = package
                .requires_any
                .iter()
                .find(|candidate| {
                    needed_packages.contains(candidate.as_str())
                        || packages.get(candidate.as_str()).is_some_and(|fact| device.installed_packages.contains_key(&fact.id))
                })
                .or_else(|| package.requires_any.first())
                .expect("requires_any is not empty");
            if !packages.contains_key(chosen.as_str()) {
                return Err(ExecutorError::UnknownRequirement { owner: format!("package {name}"), requirement: chosen.clone() });
            }
            if !needed_packages.contains(chosen.as_str()) {
                queue.push_back(Work::Package(chosen.clone()));
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    let mut capabilities: BTreeSet<String> = device.capabilities.iter().cloned().collect();
    capabilities.extend(flow.capabilities.iter().cloned());
    for name in &needed_packages {
        capabilities.extend(packages[name.as_str()].provides.iter().cloned());
    }

    for name in &needed_packages {
        let package = packages[name.as_str()];
        if !package.requires_any.is_empty() && !package.requires_any.iter().any(|item| needed_packages.contains(item)) {
            return Err(ExecutorError::MissingRequirement {
                package: name.clone(),
                requirement: format!("one of {}", package.requires_any.join(", ")),
            });
        }
        if package.requires_root && !capabilities.contains("root") {
            return Err(ExecutorError::MissingRequirement { package: name.clone(), requirement: "root".to_string() });
        }
        if package.requires_system && !capabilities.contains("system") {
            return Err(ExecutorError::MissingRequirement { package: name.clone(), requirement: "system".to_string() });
        }
        if let Some(min_tizen) = &package.min_tizen
            && compare_versions(&device.tizen_version, min_tizen)? == Ordering::Less
        {
            return Err(ExecutorError::IncompatiblePackage { package: name.clone(), message: format!("needs Tizen {min_tizen} or later") });
        }
        if !package.architectures.is_empty() && !package.architectures.iter().any(|architecture| architecture == &device.architecture) {
            return Err(ExecutorError::IncompatiblePackage {
                package: name.clone(),
                message: format!("needs architecture {}", package.architectures.join(", ")),
            });
        }
    }

    for first in &needed_packages {
        let package = packages[first.as_str()];
        for conflict in &package.conflicts {
            for second in &needed_packages {
                if second != first && (second == conflict || packages[second.as_str()].id == *conflict) {
                    return Err(ExecutorError::Conflict { first: first.clone(), second: second.clone() });
                }
            }
            for installed_id in device.installed_packages.keys() {
                let named = packages.values().any(|fact| fact.id == *installed_id && fact.name == *conflict);
                if (installed_id == conflict || named) && !needed_packages.iter().any(|name| packages[name.as_str()].id == *installed_id) {
                    return Err(ExecutorError::Conflict { first: first.clone(), second: installed_id.clone() });
                }
            }
        }
    }

    Ok(Resolution { selected_features, needed_packages })
}

/// Evaluates a step condition against the resolution and the device Tizen version.
pub fn condition_holds(condition: &Condition, resolution: &Resolution, device: &DeviceInfo) -> Result<bool, PlanError> {
    match condition {
        Condition::Always => Ok(true),
        Condition::FeatureSelected { feature } => Ok(resolution.selected_features.contains(feature)),
        Condition::PackageSelected { package } => Ok(resolution.needed_packages.contains(package)),
        Condition::All { conditions } => {
            for inner in conditions {
                if !condition_holds(inner, resolution, device)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        Condition::Any { conditions } => {
            for inner in conditions {
                if condition_holds(inner, resolution, device)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Condition::Not { condition } => Ok(!condition_holds(condition, resolution, device)?),
        Condition::TizenAtLeast { version } => Ok(compare_versions(&device.tizen_version, version)? != Ordering::Less),
        Condition::TizenBelow { version } => Ok(compare_versions(&device.tizen_version, version)? == Ordering::Less),
    }
}

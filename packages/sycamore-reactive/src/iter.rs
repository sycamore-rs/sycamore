//! Reactive utilities for dealing with lists and iterables.

use std::collections::HashMap;
use std::hash::Hash;
use std::mem;

use crate::*;

/// Function that maps a `Vec` to another `Vec` via a map function and a key.
///
/// The mapped `Vec` is lazily computed, meaning that it's value will only be updated when
/// requested. Modifications to the input `Vec` are diffed using keys to prevent recomputing values
/// that have not changed. An item that is no longer equal to the previous item with the same key is
/// recomputed.
///
/// This function is the underlying utility behind `Keyed`.
///
/// # Params
/// * `list` - The list to be mapped. The list must be a [`Signal`] (obtained from a [`MutSignal`])
///   and therefore reactive.
/// * `map_fn` - A closure that maps from the input type to the output type.
/// * `key_fn` - A closure that returns an _unique_ key to each entry.
///
///  _Credits: Based on TypeScript implementation in <https://github.com/solidjs/solid>_
pub fn map_keyed<T, K, U>(
    list: impl Into<MaybeDyn<Vec<T>>> + 'static,
    mut map_fn: impl FnMut(T) -> U + 'static,
    key_fn: impl Fn(&T) -> K + 'static,
) -> Signal<Vec<U>>
where
    T: PartialEq + Clone + 'static,
    K: Eq + Hash,
    U: Clone,
{
    let list = list.into();
    // Previous state used for diffing.
    let mut items = Vec::new();

    let mut mapped: Vec<U> = Vec::new();
    let mut mapped_tmp: Vec<Option<U>> = Vec::new();

    let mut disposers: Vec<Option<NodeHandle>> = Vec::new();
    let mut disposers_tmp: Vec<Option<NodeHandle>> = Vec::new();

    // Diff and update signal each time list is updated.
    let _list = list.clone();
    let mut update = move || {
        let new_items = _list.get_clone();
        if new_items.is_empty() {
            // Fast path for removing all items.
            for dis in mem::take(&mut disposers) {
                dis.unwrap().dispose();
            }
            mapped = Vec::new();
        } else if items.is_empty() {
            // Fast path for new create.
            mapped.reserve(new_items.len());
            disposers.reserve(new_items.len());

            for new_item in new_items.iter().cloned() {
                let map_fn = &mut map_fn;
                let mapped = &mut mapped;
                let new_disposer = create_child_scope(move || mapped.push(map_fn(new_item)));
                disposers.push(Some(new_disposer));
            }
        } else {
            mapped_tmp.clear();
            mapped_tmp.resize(new_items.len(), None);

            disposers_tmp.clear();
            disposers_tmp.resize_with(new_items.len(), || None);

            // Skip common prefix.
            let min_len = usize::min(items.len(), new_items.len());
            let start = items
                .iter()
                .zip(new_items.iter())
                .position(|(a, b)| a != b)
                .unwrap_or(min_len);
            debug_assert!(
                (items.get(start).is_none() && new_items.get(start).is_none())
                    || (items.get(start) != new_items.get(start)),
                "start is the first index where items[start] != new_items[start]"
            );

            // Skip common suffix.
            let mut end = items.len();
            let mut new_end = new_items.len();
            while end > start && new_end > start && items[end - 1] == new_items[new_end - 1] {
                end -= 1;
                new_end -= 1;
                mapped_tmp[new_end] = Some(mapped[end].clone());
                disposers_tmp[new_end] = disposers[end].take();
            }
            debug_assert!(
                if end != 0 && new_end != 0 {
                    (end == items.len() && new_end == new_items.len())
                        || (items[end - 1] != new_items[new_end - 1])
                } else {
                    true
                },
                "end and new_end are the last indexes where items[end - 1] != new_items[new_end - 1]"
            );

            // 0) Prepare a map of indices in new_items. Scan backwards so we encounter them in
            // natural order.
            let mut new_indices = HashMap::with_capacity(new_end - start);

            // Indexes for new_indices_next are shifted by start because values at 0..start are
            // always None.
            let mut new_indices_next = vec![None; new_end - start];
            for j in (start..new_end).rev() {
                let item = &new_items[j];
                let key = key_fn(item);
                let i = new_indices.get(&key);
                new_indices_next[j - start] = i.copied();
                new_indices.insert(key, j);
            }

            // 1) Step through old items and see if they can be found in new set; if so, mark
            // them as moved.
            for i in start..end {
                let item = &items[i];
                let key = key_fn(item);
                // j is index of item with the same key in new_items. Every index is only used once.
                let j = new_indices.remove(&key);
                if let Some(next) = j.and_then(|j| new_indices_next[j - start]) {
                    new_indices.insert(key, next);
                }
                match j {
                    // Moved.
                    Some(j) if *item == new_items[j] => {
                        mapped_tmp[j] = Some(mapped[i].clone());
                        disposers_tmp[j] = disposers[i].take();
                    }
                    // Removed, or changed in which case it is created again in step 2.
                    _ => disposers[i].take().unwrap().dispose(),
                }
            }

            // 2) Set all the new values, pulling from the moved array if copied, otherwise
            // entering the new value.
            for j in start..new_items.len() {
                if matches!(mapped_tmp.get(j), Some(Some(_))) {
                    // Pull from moved array.
                    if j >= mapped.len() {
                        debug_assert_eq!(mapped.len(), j);
                        mapped.push(mapped_tmp[j].clone().unwrap());
                        disposers.push(disposers_tmp[j].take());
                    } else {
                        mapped[j] = mapped_tmp[j].clone().unwrap();
                        disposers[j] = disposers_tmp[j].take();
                    }
                } else {
                    // Create new value.
                    let mut tmp = None;
                    let new_item = new_items[j].clone();
                    let new_disposer = create_child_scope(|| tmp = Some(map_fn(new_item)));
                    if mapped.len() > j {
                        mapped[j] = tmp.unwrap();
                        disposers[j] = Some(new_disposer);
                    } else {
                        mapped.push(tmp.unwrap());
                        disposers.push(Some(new_disposer));
                    }
                }
            }
        }

        // 3) In case the new set is shorter than the old, set the length of the mapped array.
        mapped.truncate(new_items.len());
        disposers.truncate(new_items.len());

        // 4) Save a copy of the mapped items for the next update.
        debug_assert!(
            [mapped.len(), disposers.len()]
                .iter()
                .all(|l| *l == new_items.len())
        );
        items = new_items;

        mapped.clone()
    };
    let scope = use_current_scope();
    *create_memo(on(list, move || scope.run_in(&mut update)))
}

/// Function that maps a `Vec` to another `Vec` via a map function.
///
/// The mapped `Vec` is lazily computed, meaning that it's value will only be updated when
/// requested. Modifications to the input `Vec` are diffed by index to prevent recomputing values
/// that have not changed.
///
/// Generally, it is preferred to use [`map_keyed`] instead when a key function
/// is available.
///
/// This function is the underlying utility behind `Indexed`.
///
/// # Params
/// * `list` - The list to be mapped. The list must be a [`Signal`] (obtained from a [`MutSignal`])
///   and therefore reactive.
/// * `map_fn` - A closure that maps from the input type to the output type.
pub fn map_indexed<T, U>(
    list: impl Into<MaybeDyn<Vec<T>>> + 'static,
    mut map_fn: impl FnMut(T) -> U + 'static,
) -> Signal<Vec<U>>
where
    T: PartialEq + Clone + 'static,
    U: Clone,
{
    let list = list.into();
    // Previous state used for diffing.
    let mut items = Vec::new();
    let mut mapped = Vec::new();
    let mut disposers: Vec<NodeHandle> = Vec::new();

    // Diff and update signal each time list is updated.
    let _list = list.clone();
    let mut update = move || {
        let new_items = _list.get_clone();

        if new_items.is_empty() {
            // Fast path for removing all items.
            for dis in mem::take(&mut disposers) {
                dis.dispose();
            }
            items = Vec::new();
            mapped = Vec::new();
        } else {
            // Pre-allocate space needed
            if new_items.len() > items.len() {
                let new_count = new_items.len() - items.len();
                mapped.reserve(new_count);
                disposers.reserve(new_count);
            }

            for (i, new_item) in new_items.iter().cloned().enumerate() {
                let item = items.get(i);
                // We lift the equality out of the else if branch to satisfy borrow checker.
                let eqs = item != Some(&new_item);

                if item.is_none() || eqs {
                    let mut tmp = None;
                    let new_disposer = create_child_scope(|| tmp = Some(map_fn(new_item)));
                    if item.is_none() {
                        mapped.push(tmp.unwrap());
                        disposers.push(new_disposer);
                    } else if eqs {
                        mapped[i] = tmp.unwrap();
                        let prev = mem::replace(&mut disposers[i], new_disposer);
                        prev.dispose();
                    }
                }
            }

            if new_items.len() < items.len() {
                for _i in new_items.len()..items.len() {
                    disposers.pop().unwrap().dispose();
                }
            }

            // In case the new set is shorter than the old, set the length of the mapped array.
            mapped.truncate(new_items.len());

            // Save a copy of the mapped items for the next update.
            debug_assert!(
                [mapped.len(), disposers.len()]
                    .iter()
                    .all(|l| *l == new_items.len())
            );
            items = new_items;
        }

        // Update signal to trigger updates.
        mapped.clone()
    };
    let scope = use_current_scope();
    *create_memo(on(list, move || scope.run_in(&mut update)))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn keyed() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let mapped = map_keyed(a, |x| x * 2, |x| *x);
            assert_eq!(mapped.get_clone(), vec![2, 4, 6]);

            a.set(vec![1, 2, 3, 4]);
            assert_eq!(mapped.get_clone(), vec![2, 4, 6, 8]);

            a.set(vec![2, 2, 3, 4]);
            assert_eq!(mapped.get_clone(), vec![4, 4, 6, 8]);
        });
    }

    #[test]
    fn keyed_recompute_everything() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let mapped = map_keyed(a, |x| x * 2, |x| *x);
            assert_eq!(mapped.get_clone(), vec![2, 4, 6]);

            a.set(vec![4, 5, 6]);
            assert_eq!(mapped.get_clone(), vec![8, 10, 12]);
        });
    }

    /// Test fast path for clearing Vec.
    #[test]
    fn keyed_clear() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let mapped = map_keyed(a, |x| x * 2, |x| *x);

            a.set(Vec::new());
            assert_eq!(mapped.get_clone(), Vec::<i32>::new());
        });
    }

    /// Test that using [`Scope::map_keyed`] will reuse previous computations.
    #[test]
    fn keyed_use_previous_computation() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let counter = Rc::new(Cell::new(0));
            let mapped = map_keyed(
                a,
                {
                    let counter = Rc::clone(&counter);
                    move |_| {
                        counter.set(counter.get() + 1);
                        counter.get()
                    }
                },
                |x| *x,
            );
            assert_eq!(mapped.get_clone(), vec![1, 2, 3]);

            a.set(vec![1, 2]);
            assert_eq!(mapped.get_clone(), vec![1, 2]);

            a.set(vec![1, 2, 4]);
            assert_eq!(mapped.get_clone(), vec![1, 2, 4]);

            a.set(vec![1, 2, 3, 4]);
            assert_eq!(mapped.get_clone(), vec![1, 2, 5, 4]);
        });
    }

    #[test]
    fn keyed_call_cleanup_on_remove() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let counter = Rc::new(Cell::new(0));
            let _mapped = map_keyed(
                a,
                {
                    let counter = Rc::clone(&counter);
                    move |_| {
                        let counter = Rc::clone(&counter);
                        on_cleanup(move || {
                            counter.set(counter.get() + 1);
                        });
                    }
                },
                |x| *x,
            );
            assert_eq!(counter.get(), 0, "no cleanup yet");

            a.set(vec![1, 2]);
            assert_eq!(counter.get(), 1);

            a.set(vec![1, 2, 3]);
            assert_eq!(counter.get(), 1);

            a.set(vec![1, 3]);
            assert_eq!(counter.get(), 2);
        });
    }

    #[test]
    fn keyed_call_cleanup_on_remove_all() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let counter = Rc::new(Cell::new(0));
            let _mapped = map_keyed(
                a,
                {
                    let counter = Rc::clone(&counter);
                    move |_| {
                        let counter = Rc::clone(&counter);
                        on_cleanup(move || {
                            counter.set(counter.get() + 1);
                        })
                    }
                },
                |x| *x,
            );
            assert_eq!(counter.get(), 0, "no cleanup yet");

            a.set(vec![]);
            assert_eq!(counter.get(), 3);
        });
    }

    /// Regression test for <https://github.com/sycamore-rs/sycamore/issues/717>
    #[test]
    fn issue_717_keyed_should_update_changed_items() {
        let _ = create_root(|| {
            let a = create_signal(vec![("a", 1), ("b", 2), ("c", 3)]);
            let mapped = map_keyed(a, |x| x.1 * 2, |x| x.0);
            assert_eq!(mapped.get_clone(), vec![2, 4, 6]);

            a.set(vec![("a", 0), ("b", 0), ("c", 0)]);
            assert_eq!(mapped.get_clone(), vec![0, 0, 0]);

            // Moved and changed at the same time.
            a.set(vec![("c", 5), ("a", 0), ("b", 4)]);
            assert_eq!(mapped.get_clone(), vec![10, 0, 8]);
        });
    }

    type Item = (char, i32);

    /// Create a list keyed by the first element of each item. The returned closure updates the list
    /// and returns the items that were created and the items that were cleaned up.
    fn keyed_list() -> impl Fn(Vec<Item>) -> (Vec<Item>, Vec<Item>) {
        let created = create_signal(Vec::new());
        let removed = create_signal(Vec::new());
        let list = create_signal(Vec::<Item>::new());
        let mapped = map_keyed(
            list,
            move |x| {
                created.update_silent(|created| created.push(x));
                on_cleanup(move || removed.update_silent(|removed| removed.push(x)));
                x
            },
            |x| x.0,
        );

        move |items| {
            list.set(items.clone());
            assert_eq!(mapped.get_clone(), items);
            (created.take_silent(), removed.take_silent())
        }
    }

    #[test]
    fn keyed_recreate_only_changed_items() {
        let _ = create_root(|| {
            let update = keyed_list();
            update(vec![('a', 1), ('b', 1), ('c', 1), ('d', 1)]);

            // Nothing changed.
            assert_eq!(
                update(vec![('a', 1), ('b', 1), ('c', 1), ('d', 1)]),
                (vec![], vec![])
            );
            // Changed in place.
            assert_eq!(
                update(vec![('a', 1), ('b', 2), ('c', 1), ('d', 1)]),
                (vec![('b', 2)], vec![('b', 1)])
            );
            // Every item moved but only one of them changed.
            assert_eq!(
                update(vec![('d', 1), ('c', 2), ('a', 1), ('b', 2)]),
                (vec![('c', 2)], vec![('c', 1)])
            );
            // Changed while other items are added and removed.
            assert_eq!(
                update(vec![('e', 1), ('b', 2), ('d', 2), ('f', 1), ('c', 2)]),
                (vec![('e', 1), ('d', 2), ('f', 1)], vec![('d', 1), ('a', 1)])
            );
            // The remaining items are only cleaned up now.
            assert_eq!(
                update(vec![]),
                (
                    vec![],
                    vec![('e', 1), ('b', 2), ('d', 2), ('f', 1), ('c', 2)]
                )
            );
        });
    }

    /// Items with the same key are matched in order.
    #[test]
    fn keyed_duplicate_keys() {
        let _ = create_root(|| {
            let update = keyed_list();
            update(vec![('a', 1), ('b', 1), ('b', 2), ('c', 1)]);

            // Moved but not changed.
            assert_eq!(
                update(vec![('c', 1), ('b', 1), ('b', 2), ('a', 1)]),
                (vec![], vec![])
            );
            // Only the second duplicate changed.
            assert_eq!(
                update(vec![('a', 1), ('b', 1), ('b', 3), ('c', 1)]),
                (vec![('b', 3)], vec![('b', 2)])
            );
            // The second duplicate is removed.
            assert_eq!(
                update(vec![('c', 1), ('b', 1), ('a', 1)]),
                (vec![], vec![('b', 3)])
            );
            // Equal duplicates do not share a scope.
            assert_eq!(
                update(vec![('a', 1), ('b', 1), ('b', 1), ('c', 1)]),
                (vec![('b', 1)], vec![])
            );
            assert_eq!(
                update(vec![('c', 1), ('b', 1), ('a', 1)]),
                (vec![], vec![('b', 1)])
            );
            assert_eq!(update(vec![]), (vec![], vec![('c', 1), ('b', 1), ('a', 1)]));
        });
    }

    #[test]
    fn indexed() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let mapped = map_indexed(a, |x| x * 2);
            assert_eq!(mapped.get_clone(), vec![2, 4, 6]);

            a.set(vec![1, 2, 3, 4]);
            assert_eq!(mapped.get_clone(), vec![2, 4, 6, 8]);

            a.set(vec![2, 2, 3, 4]);
            assert_eq!(mapped.get_clone(), vec![4, 4, 6, 8]);
        });
    }

    /// Test fast path for clearing Vec.
    #[test]
    fn indexed_clear() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let mapped = map_indexed(a, |x| x * 2);

            a.set(Vec::new());
            assert_eq!(mapped.get_clone(), Vec::<i32>::new());
        });
    }

    /// Test that result of mapped function can be listened to.
    #[test]
    fn indexed_react() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let mapped = map_indexed(a, |x| x * 2);

            let counter = create_signal(0);
            create_effect(move || {
                counter.set(counter.get_untracked() + 1);
                mapped.track();
            });

            assert_eq!(counter.get(), 1);
            a.set(vec![1, 2, 3, 4]);
            assert_eq!(counter.get(), 2);
        });
    }

    /// Test that using [`map_indexed`] will reuse previous computations.
    #[test]
    fn indexed_use_previous_computation() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let counter = Rc::new(Cell::new(0));
            let mapped = map_indexed(a, {
                let counter = Rc::clone(&counter);
                move |_| {
                    counter.set(counter.get() + 1);
                    counter.get()
                }
            });
            assert_eq!(mapped.get_clone(), vec![1, 2, 3]);

            a.set(vec![1, 2]);
            assert_eq!(mapped.get_clone(), vec![1, 2]);

            a.set(vec![1, 2, 4]);
            assert_eq!(mapped.get_clone(), vec![1, 2, 4]);

            a.set(vec![1, 3, 4]);
            assert_eq!(mapped.get_clone(), vec![1, 5, 4]);
        });
    }

    #[test]
    fn indexed_call_cleanup_on_remove() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let counter = Rc::new(Cell::new(0));
            let _mapped = map_indexed(a, {
                let counter = Rc::clone(&counter);
                move |_| {
                    let counter = Rc::clone(&counter);
                    on_cleanup(move || {
                        counter.set(counter.get() + 1);
                    });
                }
            });
            assert_eq!(counter.get(), 0, "no cleanup yet");

            a.set(vec![1, 2]);
            assert_eq!(counter.get(), 1);

            a.set(vec![1, 2, 3]);
            assert_eq!(counter.get(), 1);

            a.set(vec![1, 3]);
            assert_eq!(counter.get(), 3);
        });
    }

    #[test]
    fn indexed_call_cleanup_on_remove_all() {
        let _ = create_root(|| {
            let a = create_signal(vec![1, 2, 3]);
            let counter = Rc::new(Cell::new(0));
            let _mapped = map_indexed(a, {
                let counter = Rc::clone(&counter);
                move |_| {
                    let counter = Rc::clone(&counter);
                    on_cleanup(move || {
                        counter.set(counter.get() + 1);
                    })
                }
            });
            assert_eq!(counter.get(), 0, "no cleanup yet");

            a.set(vec![]);
            assert_eq!(counter.get(), 3);
        });
    }

    /// Regression test for <https://github.com/sycamore-rs/sycamore/issues/739>
    #[test]
    fn issue_739_keyed_should_not_track_nested_signals() {
        let _ = create_root(|| {
            let items = create_signal(vec![create_signal(1), create_signal(2)]);
            map_keyed(items, |x| on_cleanup(move || x.dispose()), |x| x.get());
            items.set(items.get_clone()[1..].to_vec());
        });
    }

    /// Regression test for <https://github.com/sycamore-rs/sycamore/issues/739>
    #[test]
    fn issue_739_indexed_should_not_track_nested_signals() {
        let _ = create_root(|| {
            let items = create_signal(vec![create_signal(()), create_signal(())]);
            map_indexed(items, |x| on_cleanup(move || x.dispose()));
            items.set(items.get_clone()[1..].to_vec());
        });
    }
}

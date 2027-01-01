import 'package:flutter/material.dart';

import 'backend.dart';
import 'item_tile.dart';
import 'people_page.dart';

class ListPage extends StatefulWidget {
  const ListPage({super.key, required this.list, required this.user});

  final ListsRow list;
  final User user;

  @override
  State<ListPage> createState() => _ListPageState();
}

class _ListPageState extends State<ListPage> {
  late final _list = lists.where(ListsTable.id.eq(widget.list.id)).live();
  late final _items = items
      .where(ItemsTable.listId.eq(widget.list.id))
      .order(ItemsTable.position)
      .order(ItemsTable.id)
      .limit(1000)
      .live();
  final _text = TextEditingController();
  final _field = FocusNode();
  var _isSorting = false;

  @override
  void dispose() {
    _text.dispose();
    _field.dispose();
    super.dispose();
  }

  Future<void> _add() async {
    final text = _text.text.trim();
    if (text.isEmpty) return;
    final added = await attempt(() => items.insert(ItemsTable.row(listId: widget.list.id, text: text)));
    if (added && mounted) _text.clear();
    _field.requestFocus();
  }

  /// The agent works in the backend, and what it changes arrives like everyone else's changes.
  Future<void> _sort() async {
    setState(() => _isSorting = true);
    await attempt(() async {
      final started = await app.agents.start('sort_list', input: {'list_id': widget.list.id});
      final run = await app.agents.wait(started.id);
      if (run.status != RunStatus.completed) say("The list couldn't be sorted. Please try again.");
    });
    if (mounted) setState(() => _isSorting = false);
  }

  @override
  Widget build(BuildContext context) => StreamBuilder(
    stream: _list,
    initialData: [widget.list],
    builder: (context, now) {
      final list = now.data?.firstOrNull;
      if (list == null) {
        return Scaffold(
          appBar: AppBar(),
          body: const Center(child: Text("This list isn't there, or isn't shared with you any more.")),
        );
      }

      return Scaffold(
        appBar: AppBar(
          title: Text(list.name),
          actions: [
            TextButton(onPressed: _isSorting ? null : _sort, child: Text(_isSorting ? 'Sorting…' : 'Sort')),
            IconButton(
              tooltip: 'People',
              icon: const Icon(Icons.people_outline),
              onPressed: () => Navigator.of(context).push(
                MaterialPageRoute<void>(
                  builder: (_) => PeoplePage(list: list, user: widget.user),
                ),
              ),
            ),
          ],
        ),
        body: SafeArea(
          child: Column(
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
                child: Row(
                  spacing: 8,
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _text,
                        focusNode: _field,
                        decoration: const InputDecoration(hintText: 'What do you need?', isDense: true),
                        onSubmitted: (_) => _add(),
                      ),
                    ),
                    FilledButton(onPressed: _add, child: const Text('Add')),
                  ],
                ),
              ),
              Expanded(
                child: StreamBuilder(
                  stream: _items,
                  builder: (_, now) => switch (now.data) {
                    null => const Center(child: CircularProgressIndicator()),
                    [] => const Center(child: Text('Nothing on this list yet.')),
                    final all => ItemList(items: all),
                  },
                ),
              ),
            ],
          ),
        ),
      );
    },
  );
}

/// The items by section, in the order they come in, and what is done at the end.
class ItemList extends StatelessWidget {
  const ItemList({super.key, required this.items});

  final List<ItemsRow> items;

  @override
  Widget build(BuildContext context) {
    final open = items.where((item) => !item.done).toList();
    final done = items.where((item) => item.done).toList();
    final hasSections = open.any((item) => item.section != null);
    Widget title(String text) => Padding(
      padding: const EdgeInsets.fromLTRB(16, 20, 16, 4),
      child: Text(text, style: TextStyle(color: Theme.of(context).colorScheme.onSurfaceVariant)),
    );

    return ListView(
      children: [
        for (final (place, item) in open.indexed) ...[
          if (hasSections && (place == 0 || open[place - 1].section != item.section))
            title(item.section ?? 'Not sorted yet'),
          ItemTile(key: ValueKey(item.id), item: item),
        ],
        if (done.isNotEmpty) title('Done'),
        for (final item in done) ItemTile(key: ValueKey(item.id), item: item),
      ],
    );
  }
}

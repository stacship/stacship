import 'package:flutter/material.dart';

import 'backend.dart';
import 'list_page.dart';

class ListsPage extends StatefulWidget {
  const ListsPage({super.key, required this.user});

  final User user;

  @override
  State<ListsPage> createState() => _ListsPageState();
}

class _ListsPageState extends State<ListsPage> {
  // Here and not in build, where it would start again each time...
  final _lists = lists.order(ListsTable.createdAt).live();

  Future<void> _add() async {
    final name = await askForText(context, title: 'New list', hint: 'Such as Groceries', button: 'Add');
    if (name == null) return;
    await attempt(() async {
      final list = await lists.returning().insert(ListsTable.row(name: name));
      if (mounted) _open(list);
    });
  }

  void _open(ListsRow list) => Navigator.of(context).push(
    MaterialPageRoute<void>(
      builder: (_) => ListPage(list: list, user: widget.user),
    ),
  );

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(
      title: const Text('Lists'),
      actions: [TextButton(onPressed: () => attempt(app.auth.signOut), child: const Text('Sign out'))],
    ),
    body: StreamBuilder(
      stream: _lists,
      builder: (_, now) => switch (now.data) {
        null => const Center(child: CircularProgressIndicator()),
        [] => const Center(child: Text('No lists yet.')),
        final all => ListView(
          children: [
            for (final list in all)
              ListTile(
                title: Text(list.name),
                subtitle: list.owner == widget.user.id ? null : const Text('Shared with you'),
                trailing: const Icon(Icons.chevron_right),
                onTap: () => _open(list),
              ),
          ],
        ),
      },
    ),
    floatingActionButton: FilledButton.icon(
      onPressed: _add,
      icon: const Icon(Icons.add),
      label: const Text('New list'),
    ),
  );
}

/// What someone typed, or null when they changed their mind.
Future<String?> askForText(
  BuildContext context, {
  required String title,
  required String hint,
  required String button,
  TextInputType? keyboard,
}) async {
  var text = '';
  final answer = await showDialog<String>(
    context: context,
    builder: (context) => AlertDialog(
      title: Text(title),
      content: TextField(
        autofocus: true,
        decoration: InputDecoration(hintText: hint),
        keyboardType: keyboard,
        onChanged: (now) => text = now,
        onSubmitted: (now) => Navigator.pop(context, now),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        TextButton(onPressed: () => Navigator.pop(context, text), child: Text(button)),
      ],
    ),
  );
  final trimmed = answer?.trim() ?? '';

  return trimmed.isEmpty ? null : trimmed;
}

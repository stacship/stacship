import 'dart:math';

import 'package:flutter/material.dart';
import 'package:image_picker/image_picker.dart';

import 'backend.dart';

class ItemTile extends StatefulWidget {
  const ItemTile({super.key, required this.item});

  final ItemsRow item;

  @override
  State<ItemTile> createState() => _ItemTileState();
}

class _ItemTileState extends State<ItemTile> {
  late Future<String?> _address = _find();
  double? _progress;

  @override
  void didUpdateWidget(ItemTile old) {
    super.didUpdateWidget(old);
    if (old.item.photo != widget.item.photo) _address = _find();
  }

  /// The address of the photo, or null if there is none. Someone else may have deleted it a moment ago.
  Future<String?> _find() async {
    final photo = widget.item.photo;
    if (photo == null) return null;
    try {
      return await photos.url(photo);
    } on StacShipError {
      return null;
    }
  }

  Query<ItemsRow, ItemsRow> get _row => items.where(ItemsTable.id.eq(widget.item.id));

  Future<void> _addPhoto() async {
    final file = await ImagePicker().pickImage(source: ImageSource.gallery, maxWidth: 1600);
    if (file == null) return;
    final bytes = await file.readAsBytes();
    // The path starts with the list, and policies let everyone on it see the photo...
    final name = List.generate(16, (_) => Random.secure().nextInt(256).toRadixString(16).padLeft(2, '0')).join();
    final path = '${widget.item.listId}/$name';
    final type = file.mimeType ?? (file.name.toLowerCase().endsWith('.png') ? 'image/png' : 'image/jpeg');
    await attempt(() async {
      await photos.upload(path, bytes, type: type, onProgress: _show);
      await _row.update([ItemsTable.photo.to(path)]);
    });
    _show(null);
  }

  void _show(double? progress) {
    if (mounted) setState(() => _progress = progress);
  }

  @override
  Widget build(BuildContext context) {
    final item = widget.item;

    return Dismissible(
      key: ValueKey(item.id),
      direction: DismissDirection.endToStart,
      background: Container(
        alignment: Alignment.centerRight,
        padding: const EdgeInsets.only(right: 24),
        color: Theme.of(context).colorScheme.errorContainer,
        child: const Text('Delete'),
      ),
      confirmDismiss: (_) => attempt(_row.delete),
      child: ListTile(
        leading: Checkbox(
          value: item.done,
          semanticLabel: item.text,
          onChanged: (done) => attempt(() => _row.update([ItemsTable.done.to(done!)])),
        ),
        title: Text(item.text, style: item.done ? const TextStyle(decoration: TextDecoration.lineThrough) : null),
        trailing: _progress != null
            ? SizedBox.square(dimension: 24, child: CircularProgressIndicator(value: _progress))
            : FutureBuilder(
                future: _address,
                builder: (_, found) => IconButton(
                  tooltip: item.photo == null ? 'Add a photo' : 'Change the photo',
                  onPressed: _addPhoto,
                  icon: found.data == null
                      ? const Icon(Icons.add_photo_alternate_outlined)
                      : ClipRRect(
                          borderRadius: BorderRadius.circular(8),
                          child: Image.network(
                            found.data!,
                            width: 40,
                            height: 40,
                            fit: BoxFit.cover,
                            semanticLabel: 'Photo of ${item.text}',
                            errorBuilder: (_, _, _) => const Icon(Icons.broken_image_outlined),
                          ),
                        ),
                ),
              ),
      ),
    );
  }
}

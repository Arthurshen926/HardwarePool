package dev.capyio.android;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.nio.file.Files;
import java.util.UUID;

/** Private provider granting read-only access to the last clipboard image. */
public final class EdgeClipboardProvider extends ContentProvider {
    static final String AUTHORITY = "dev.capyio.android.clipboard";
    static synchronized Uri publish(File cache, byte[] bytes) throws IOException {
        File dir = new File(cache, "edge-clipboard");
        if (!dir.isDirectory() && !dir.mkdir())
            throw new IOException("clipboard cache unavailable");
        String id = UUID.randomUUID().toString() + ".png";
        File current = new File(dir, id);
        Files.write(current.toPath(), bytes);
        File[] old = dir.listFiles();
        if (old != null)
            for (File f : old)
                if (!f.equals(current) && f.getName().matches("[0-9a-f-]{36}\\.png"))
                    Files.deleteIfExists(f.toPath());
        return new Uri.Builder().scheme("content").authority(AUTHORITY).appendPath(id).build();
    }
    private File image(Uri uri) throws FileNotFoundException {
        String id = uri.getLastPathSegment();
        if (!AUTHORITY.equals(uri.getAuthority()) || uri.getPathSegments().size() != 1 || id == null
            || !id.matches("[0-9a-f-]{36}\\.png"))
            throw new FileNotFoundException();
        File f = new File(new File(getContext().getCacheDir(), "edge-clipboard"), id);
        if (!f.isFile())
            throw new FileNotFoundException();
        return f;
    }
    @Override
    public boolean onCreate() {
        return true;
    }
    @Override
    public String getType(Uri uri) {
        return "image/png";
    }
    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"r".equals(mode))
            throw new FileNotFoundException();
        return ParcelFileDescriptor.open(image(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }
    @Override
    public Cursor query(Uri uri, String[] projection, String filter, String[] args, String sort) {
        String[] columns = projection == null
            ? new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE}
            : projection;
        MatrixCursor result = new MatrixCursor(columns, 1);
        try {
            File file = image(uri);
            MatrixCursor.RowBuilder row = result.newRow();
            for (String column : columns)
                row.add(OpenableColumns.DISPLAY_NAME.equals(column) ? "Screenshot.png"
                        : OpenableColumns.SIZE.equals(column)       ? file.length()
                                                                    : null);
        } catch (FileNotFoundException ignored) {
        }
        return result;
    }
    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException();
    }
    @Override
    public int delete(Uri uri, String filter, String[] args) {
        throw new UnsupportedOperationException();
    }
    @Override
    public int update(Uri uri, ContentValues values, String filter, String[] args) {
        throw new UnsupportedOperationException();
    }
}

import { useCallback, useState, useRef, useEffect } from 'react';
import { defineMessages, useIntl } from '../i18n';
import { compressImageDataUrl } from '../utils/conversionUtils';

const MAX_IMAGES_PER_MESSAGE = 10;
const i18n = defineMessages({
  imageLimit: {
    id: 'chatInput.imageLimit',
    defaultMessage: 'Attach up to {limit} images per message.',
  },
  failedToReadImage: {
    id: 'chatInput.failedToReadImage',
    defaultMessage: 'Failed to read image file',
  },
  failedToReadFile: {
    id: 'chatInput.failedToReadFile',
    defaultMessage: 'Could not get a local path for {name}.',
  },
});

interface DroppedFile {
  id: string;
  path: string;
  name: string;
  type: string;
  isImage: boolean;
  dataUrl?: string;
  isLoading: boolean;
  error?: string;
}

export const useFileDrop = () => {
  const intl = useIntl();
  const [droppedFiles, setDroppedFiles] = useState<DroppedFile[]>([]);
  const [limitError, setLimitError] = useState(false);
  const readers = useRef(new Map<string, FileReader>());
  const nextId = useRef(0);

  const clearFiles = useCallback(() => {
    readers.current.forEach((reader) => reader.abort());
    readers.current.clear();
    setDroppedFiles([]);
    setLimitError(false);
  }, []);

  useEffect(() => {
    const active = readers.current;
    return () => {
      active.forEach((reader) => reader.abort());
      active.clear();
    };
  }, []);

  const removeFile = (id: string) => {
    readers.current.get(id)?.abort();
    readers.current.delete(id);
    setDroppedFiles((files) => files.filter((file) => file.id !== id));
    setLimitError(false);
  };

  const addFiles = (files: File[]) => {
    const imageCount = droppedFiles.filter((file) => file.isImage).length;
    const incoming = files.filter((file) => file.type.startsWith('image/')).length;
    if (imageCount + incoming > MAX_IMAGES_PER_MESSAGE) {
      setLimitError(true);
      return;
    }
    setLimitError(false);

    const attachments = files.map((file): DroppedFile => {
      const isImage = file.type.startsWith('image/');
      const attachment: DroppedFile = {
        id: String(nextId.current++),
        path: '',
        name: file.name,
        type: file.type,
        isImage,
        isLoading: isImage,
      };

      if (!isImage) {
        try {
          attachment.path = window.electron.getPathForFile(file);
        } catch {
          // The bridge only returns paths for native files.
        }
        if (!attachment.path) {
          attachment.error = intl.formatMessage(i18n.failedToReadFile, { name: file.name });
        }
      }
      return attachment;
    });
    setDroppedFiles((current) => [...current, ...attachments]);

    attachments.forEach(({ id, isImage }, index) => {
      if (!isImage) return;
      const reader = new FileReader();
      readers.current.set(id, reader);
      const finish = (dataUrl?: string) => {
        if (!readers.current.delete(id)) return;
        const error = dataUrl ? undefined : intl.formatMessage(i18n.failedToReadImage);
        setDroppedFiles((current) =>
          current.map((file) =>
            file.id === id ? { ...file, dataUrl, error, isLoading: false } : file
          )
        );
      };
      reader.onload = async (event) => {
        const dataUrl = event.target?.result;
        try {
          finish(typeof dataUrl === 'string' ? await compressImageDataUrl(dataUrl) : undefined);
        } catch {
          finish();
        }
      };
      reader.onerror = () => finish();
      reader.readAsDataURL(files[index]);
    });
  };

  const handleDrop = (event: React.DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    addFiles(Array.from(event.dataTransfer.files));
  };

  const handleDragOver = (event: React.DragEvent<HTMLDivElement>) => {
    event.preventDefault();
  };

  return {
    droppedFiles,
    addFiles,
    removeFile,
    clearFiles,
    handleDrop,
    handleDragOver,
    limitError: limitError
      ? intl.formatMessage(i18n.imageLimit, { limit: MAX_IMAGES_PER_MESSAGE })
      : null,
  };
};

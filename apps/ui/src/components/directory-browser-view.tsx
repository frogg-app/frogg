import {
  ArrowUp,
  ChevronRight,
  Folder,
  FolderCheck,
  FolderGit2,
  FolderOpen,
  FolderPlus,
  HardDrive,
  House,
  Pencil,
} from "lucide-react-native";
import {
  Fragment,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  type ComponentType,
  type ReactNode,
} from "react";
import { Pressable, ScrollView, Text, View, type PressableStateCallbackType } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import {
  breadcrumbSegments,
  type BreadcrumbSegment,
  type DirectoryBrowserRow,
  type DirectoryPlace,
} from "@/add-project-flow/directory-browser";
import { Button } from "@/components/ui/button";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
  useContextMenu,
} from "@/components/ui/context-menu";
import {
  EditingTextInput as TextInput,
  type EditingTextInputHandle,
} from "@/components/ui/text-input";
import { i18n } from "@/localisation/i18next";
import { shortenPath } from "@/utils/shorten-path";

type IconComponent = ComponentType<{ size?: number; color?: string }>;

interface IconProps {
  icon: IconComponent;
  size?: number;
  color?: string;
}

function Icon({ icon: Component, size, color }: IconProps) {
  return <Component size={size} color={color} />;
}

const MutedIcon = withUnistyles(Icon, (theme) => ({ color: theme.colors.foregroundMuted }));
const ThemedTextInput = withUnistyles(TextInput, (theme) => ({
  placeholderTextColor: theme.colors.foregroundMuted,
}));

const NEW_FOLDER_ICON = <MutedIcon icon={FolderPlus} size={14} />;
const USE_FOLDER_ICON = <MutedIcon icon={FolderCheck} size={14} />;
const OPEN_FOLDER_ICON = <MutedIcon icon={FolderOpen} size={14} />;

/** Two clicks on the same row within this window open it, like a file manager. */
const DOUBLE_CLICK_MS = 400;

function hoverStyle(base: object, active: object) {
  return ({ hovered = false, pressed }: PressableStateCallbackType & { hovered?: boolean }) => [
    base,
    (hovered || pressed) && active,
  ];
}

const toolButtonStyle = hoverStyle(
  { width: 28, height: 28, alignItems: "center", justifyContent: "center", borderRadius: 6 },
  { backgroundColor: "rgba(127,127,127,0.18)" },
);

export interface NewFolderState {
  name: string;
  onChange: (name: string) => void;
  onSubmit: () => void;
  onCancel: () => void;
}

export interface DirectoryBrowserViewProps {
  currentPath: string;
  rows: DirectoryBrowserRow[];
  activeIndex: number;
  onHighlight: (index: number) => void;
  editable: boolean;
  onNavigate: (path: string) => void;
  onUp: (() => void) | null;
  places: DirectoryPlace[];
  locations: DirectoryPlace[];
  showSidebar: boolean;
  /** The page's filter field, rendered in the toolbar. */
  searchField: ReactNode;
  /** Errors, loading and empty states, shown above the folder list. */
  status: ReactNode;
  newFolder: NewFolderState | null;
  editingPath: boolean;
  onEditingPathChange: (editing: boolean) => void;
  onTextFieldFocusChange: (focused: boolean) => void;
  /** Opens the inline New folder row in the current directory. */
  onNewFolder: () => void;
  /** Uses a folder as the target (adds it, or clones into it). */
  onUseFolder: (path: string) => void;
  /** Label of the primary action, for the right-click menus. */
  useLabel: string;
}

/**
 * The Add project directory browser, laid out like Finder or GNOME Files: a
 * toolbar with Up, clickable breadcrumbs (or an editable path) and search; a
 * sidebar of places; and the folder list. The page owns state and actions.
 */
export function DirectoryBrowserView(props: DirectoryBrowserViewProps) {
  const { onEditingPathChange } = props;
  const stopEditingPath = useCallback(() => onEditingPathChange(false), [onEditingPathChange]);
  const startEditingPath = useCallback(() => onEditingPathChange(true), [onEditingPathChange]);
  const { onUseFolder, currentPath } = props;
  const chooseCurrent = useCallback(() => onUseFolder(currentPath), [currentPath, onUseFolder]);
  return (
    <View style={styles.root} testID="add-project-flow-directory-browser">
      <View style={styles.toolbar}>
        <Pressable
          onPress={props.onUp ?? undefined}
          disabled={!props.onUp || !props.editable}
          style={toolButtonStyle}
          accessibilityRole="button"
          accessibilityLabel={i18n.t("directoryBrowser.parent")}
          testID="add-project-flow-up-directory"
        >
          <MutedIcon icon={ArrowUp} size={16} />
        </Pressable>
        {props.editingPath ? (
          <PathEditor
            path={props.currentPath}
            onNavigate={props.onNavigate}
            onDone={stopEditingPath}
            onFocusChange={props.onTextFieldFocusChange}
          />
        ) : (
          <Breadcrumbs
            path={props.currentPath}
            editable={props.editable}
            onNavigate={props.onNavigate}
            onEdit={startEditingPath}
          />
        )}
        <Pressable
          onPress={props.onNewFolder}
          disabled={!props.editable}
          style={toolButtonStyle}
          accessibilityRole="button"
          accessibilityLabel={i18n.t("directoryBrowser.newFolder")}
          testID="add-project-flow-new-folder-tool"
        >
          <MutedIcon icon={FolderPlus} size={16} />
        </Pressable>
        <View style={styles.search}>{props.searchField}</View>
      </View>
      <View style={styles.body}>
        {props.showSidebar ? (
          <Sidebar
            currentPath={props.currentPath}
            places={props.places}
            locations={props.locations}
            onNavigate={props.onNavigate}
          />
        ) : null}
        <ContextMenu>
          <ListContextTarget>
            <ScrollView
              style={styles.list}
              contentContainerStyle={styles.listContent}
              keyboardShouldPersistTaps="always"
              testID="add-project-flow-results"
            >
              {props.newFolder ? (
                <NewFolderRow {...props.newFolder} onFocusChange={props.onTextFieldFocusChange} />
              ) : null}
              {props.status}
              {props.rows.map((row, index) => (
                <FolderRow
                  key={row.id}
                  row={row}
                  index={index}
                  active={index === props.activeIndex}
                  onHighlight={props.onHighlight}
                  onNewFolder={props.onNewFolder}
                  onUseFolder={props.onUseFolder}
                  useLabel={props.useLabel}
                />
              ))}
            </ScrollView>
          </ListContextTarget>
          <ContextMenuContent>
            <ContextMenuItem
              leading={NEW_FOLDER_ICON}
              onSelect={props.onNewFolder}
              testID="add-project-flow-menu-new-folder"
            >
              {i18n.t("directoryBrowser.newFolder")}
            </ContextMenuItem>
            <ContextMenuItem
              leading={USE_FOLDER_ICON}
              onSelect={chooseCurrent}
              testID="add-project-flow-menu-use-current"
            >
              {props.useLabel}
            </ContextMenuItem>
          </ContextMenuContent>
        </ContextMenu>
      </View>
    </View>
  );
}

function Breadcrumbs({
  path,
  editable,
  onNavigate,
  onEdit,
}: {
  path: string;
  editable: boolean;
  onNavigate: (path: string) => void;
  onEdit: () => void;
}) {
  const segments = useMemo(() => breadcrumbSegments(path), [path]);
  const scrollRef = useRef<ScrollView>(null);
  // Keep the deepest segment in view when the path is wider than the bar.
  useEffect(() => {
    const timer = setTimeout(() => scrollRef.current?.scrollToEnd({ animated: false }), 0);
    return () => clearTimeout(timer);
  }, [path]);
  return (
    <View style={styles.crumbBar} testID="add-project-flow-breadcrumbs">
      <ScrollView
        ref={scrollRef}
        horizontal
        showsHorizontalScrollIndicator={false}
        style={styles.crumbScroll}
        contentContainerStyle={styles.crumbContent}
      >
        {segments.map((segment, index) => {
          const last = index === segments.length - 1;
          return (
            <Fragment key={segment.path}>
              {index > 0 ? <MutedIcon icon={ChevronRight} size={14} /> : null}
              <Crumb segment={segment} current={last} editable={editable} onNavigate={onNavigate} />
            </Fragment>
          );
        })}
      </ScrollView>
      <Pressable
        onPress={onEdit}
        disabled={!editable}
        style={toolButtonStyle}
        accessibilityRole="button"
        accessibilityLabel={i18n.t("directoryBrowser.editPath")}
        testID="add-project-flow-edit-path"
      >
        <MutedIcon icon={Pencil} size={14} />
      </Pressable>
    </View>
  );
}

function Crumb({
  segment,
  current,
  editable,
  onNavigate,
}: {
  segment: BreadcrumbSegment;
  current: boolean;
  editable: boolean;
  onNavigate: (path: string) => void;
}) {
  const handlePress = useCallback(() => onNavigate(segment.path), [onNavigate, segment.path]);
  return (
    <Pressable
      onPress={handlePress}
      disabled={!editable || current}
      style={crumbStyle}
      accessibilityRole="button"
      testID={`add-project-flow-crumb-${encodeURIComponent(segment.path)}`}
    >
      <Text style={current ? styles.crumbCurrent : styles.crumb} numberOfLines={1}>
        {segment.label}
      </Text>
    </Pressable>
  );
}

const crumbStyle = hoverStyle(
  { paddingHorizontal: 6, paddingVertical: 3, borderRadius: 5 },
  { backgroundColor: "rgba(127,127,127,0.18)" },
);

/** The typed-path mode of the breadcrumb bar (Ctrl+L or the pencil). */
function PathEditor({
  path,
  onNavigate,
  onDone,
  onFocusChange,
}: {
  path: string;
  onNavigate: (path: string) => void;
  onDone: () => void;
  onFocusChange: (focused: boolean) => void;
}) {
  const inputRef = useRef<EditingTextInputHandle>(null);
  useEffect(() => {
    const timer = setTimeout(() => {
      inputRef.current?.focus();
      inputRef.current?.replaceText(path, { start: 0, end: path.length });
    }, 0);
    return () => clearTimeout(timer);
    // Focus once, when editing starts.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const finish = useCallback(() => {
    onFocusChange(false);
    onDone();
  }, [onDone, onFocusChange]);
  const handleFocus = useCallback(() => onFocusChange(true), [onFocusChange]);
  const submit = useCallback(() => {
    const value = inputRef.current?.getText().trim() ?? "";
    if (value && value !== path) onNavigate(value);
    finish();
  }, [finish, onNavigate, path]);
  const handleKeyPress = useCallback(
    ({ nativeEvent: { key } }: { nativeEvent: { key: string } }) => {
      if (key === "Escape") finish();
    },
    [finish],
  );
  return (
    <View style={[styles.crumbBar, styles.crumbBarEditing]} testID="add-project-flow-path-bar">
      <ThemedTextInput
        ref={inputRef}
        initialValue={path}
        style={styles.pathInput}
        placeholder={i18n.t("directoryBrowser.pathPlaceholder")}
        accessibilityLabel={i18n.t("directoryBrowser.pathLabel")}
        autoCapitalize="none"
        autoCorrect={false}
        returnKeyType="go"
        onFocus={handleFocus}
        onBlur={finish}
        onKeyPress={handleKeyPress}
        onSubmitEditing={submit}
        testID="add-project-flow-path-bar-input"
      />
    </View>
  );
}

function placeIcon(place: DirectoryPlace): IconComponent {
  if (place.kind === "home") return House;
  if (place.kind === "root") return HardDrive;
  if (place.kind === "projects") return FolderGit2;
  return Folder;
}

function Sidebar({
  currentPath,
  places,
  locations,
  onNavigate,
}: {
  currentPath: string;
  places: DirectoryPlace[];
  locations: DirectoryPlace[];
  onNavigate: (path: string) => void;
}) {
  const current = shortenPath(currentPath);
  const renderPlace = (place: DirectoryPlace) => (
    <PlaceItem
      key={place.id}
      place={place}
      active={shortenPath(place.path) === current}
      onNavigate={onNavigate}
    />
  );
  return (
    <ScrollView style={styles.sidebar} contentContainerStyle={styles.sidebarContent}>
      <Text style={styles.sidebarHeading}>{i18n.t("directoryBrowser.placesHeading")}</Text>
      {places.map(renderPlace)}
      {locations.length > 0 ? (
        <>
          <Text style={[styles.sidebarHeading, styles.sidebarHeadingSpaced]}>
            {i18n.t("directoryBrowser.locationsHeading")}
          </Text>
          {locations.map(renderPlace)}
        </>
      ) : null}
    </ScrollView>
  );
}

function PlaceItem({
  place,
  active,
  onNavigate,
}: {
  place: DirectoryPlace;
  active: boolean;
  onNavigate: (path: string) => void;
}) {
  const handlePress = useCallback(() => onNavigate(place.path), [onNavigate, place.path]);
  const style = useCallback(
    ({ hovered = false, pressed }: PressableStateCallbackType & { hovered?: boolean }) => [
      styles.place,
      (hovered || pressed) && styles.placeHover,
      active && styles.placeActive,
    ],
    [active],
  );
  return (
    <Pressable
      onPress={handlePress}
      style={style}
      accessibilityRole="button"
      testID={`add-project-flow-place-${place.id}`}
    >
      <MutedIcon icon={placeIcon(place)} size={15} />
      <Text style={styles.placeLabel} numberOfLines={1}>
        {place.label}
      </Text>
    </Pressable>
  );
}

/** Right-clicking the list's empty space opens its menu (New folder, Use this directory). */
function ListContextTarget({ children }: { children: ReactNode }) {
  const menu = useContextMenu();
  const handleContextMenu = useCallback(
    (event: {
      nativeEvent: { pageX: number; pageY: number };
      preventDefault(): void;
      stopPropagation(): void;
    }) => {
      event.preventDefault();
      event.stopPropagation();
      menu.setAnchorRect({
        x: event.nativeEvent.pageX,
        y: event.nativeEvent.pageY,
        width: 0,
        height: 0,
      });
      menu.setOpen(true);
    },
    [menu],
  );
  return (
    <View
      {...{ onContextMenu: handleContextMenu }}
      style={styles.list}
      testID="add-project-flow-list-area"
    >
      {children}
    </View>
  );
}

function FolderRow({
  row,
  index,
  active,
  onHighlight,
  onNewFolder,
  onUseFolder,
  useLabel,
}: {
  row: DirectoryBrowserRow;
  index: number;
  active: boolean;
  onHighlight: (index: number) => void;
  onNewFolder: () => void;
  onUseFolder: (path: string) => void;
  useLabel: string;
}) {
  const highlight = useCallback(() => onHighlight(index), [index, onHighlight]);
  const chooseThis = useCallback(() => {
    if (row.path) onUseFolder(row.path);
  }, [onUseFolder, row.path]);
  const lastClickRef = useRef(0);
  // Folders select on one click and open on two; action rows run on one.
  const handlePress = useCallback(() => {
    if (row.kind !== "folder") {
      row.select();
      return;
    }
    const now = Date.now();
    if (now - lastClickRef.current < DOUBLE_CLICK_MS) {
      lastClickRef.current = 0;
      row.select();
      return;
    }
    lastClickRef.current = now;
    onHighlight(index);
  }, [index, onHighlight, row]);
  const accessibilityState = useMemo(
    () => ({ selected: active, disabled: row.disabled === true }),
    [active, row.disabled],
  );
  const style = useCallback(
    ({ hovered = false, pressed }: PressableStateCallbackType & { hovered?: boolean }) => [
      styles.row,
      (hovered || pressed) && !active && styles.rowHover,
      active && styles.rowSelected,
    ],
    [active],
  );
  const content = (
    <>
      <MutedIcon icon={row.icon} size={16} />
      <Text style={styles.rowTitle} numberOfLines={1}>
        {row.title}
      </Text>
    </>
  );
  if (row.kind !== "folder") {
    return (
      <Pressable
        onPress={handlePress}
        disabled={row.disabled}
        accessibilityRole="button"
        accessibilityState={accessibilityState}
        style={style}
        testID={row.testID}
      >
        {content}
      </Pressable>
    );
  }
  // A folder's menu acts on that folder; right-clicking also selects it, as file managers do.
  return (
    <ContextMenu>
      <ContextMenuTrigger
        onPress={handlePress}
        onContextMenu={highlight}
        onLongPress={highlight}
        disabled={row.disabled}
        accessibilityRole="button"
        accessibilityState={accessibilityState}
        style={style}
        testID={row.testID}
      >
        {content}
      </ContextMenuTrigger>
      <ContextMenuContent>
        <ContextMenuItem
          leading={OPEN_FOLDER_ICON}
          onSelect={row.select}
          testID="add-project-flow-menu-open"
        >
          {i18n.t("directoryBrowser.openHint")}
        </ContextMenuItem>
        <ContextMenuItem
          leading={USE_FOLDER_ICON}
          onSelect={chooseThis}
          testID="add-project-flow-menu-use-folder"
        >
          {useLabel}
        </ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem
          leading={NEW_FOLDER_ICON}
          onSelect={onNewFolder}
          testID="add-project-flow-menu-new-folder"
        >
          {i18n.t("directoryBrowser.newFolder")}
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  );
}

function NewFolderRow({
  name,
  onChange,
  onSubmit,
  onCancel,
  onFocusChange,
}: NewFolderState & { onFocusChange: (focused: boolean) => void }) {
  const inputRef = useRef<EditingTextInputHandle>(null);
  useEffect(() => {
    const timer = setTimeout(() => inputRef.current?.focus(), 0);
    return () => clearTimeout(timer);
  }, []);
  const handleKeyPress = useCallback(
    ({ nativeEvent: { key } }: { nativeEvent: { key: string } }) => {
      if (key === "Escape") onCancel();
    },
    [onCancel],
  );
  const handleFocus = useCallback(() => onFocusChange(true), [onFocusChange]);
  const handleBlur = useCallback(() => onFocusChange(false), [onFocusChange]);
  return (
    <View style={[styles.row, styles.rowSelected]} testID="add-project-flow-new-folder-row">
      <MutedIcon icon={FolderPlus} size={16} />
      <ThemedTextInput
        ref={inputRef}
        initialValue={name}
        onChangeText={onChange}
        onKeyPress={handleKeyPress}
        onSubmitEditing={onSubmit}
        onFocus={handleFocus}
        onBlur={handleBlur}
        placeholder={i18n.t("directoryBrowser.newFolderPlaceholder")}
        style={styles.newFolderInput}
        autoCapitalize="none"
        autoCorrect={false}
        returnKeyType="done"
        testID="add-project-flow-new-folder-input"
      />
      <Button
        size="sm"
        variant="secondary"
        onPress={onSubmit}
        testID="add-project-flow-new-folder-create"
      >
        {i18n.t("directoryBrowser.create")}
      </Button>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  root: { flex: 1, minHeight: 0 },
  toolbar: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    borderBottomWidth: 1,
    borderBottomColor: theme.colors.border,
  },
  crumbBar: {
    flex: 1,
    minWidth: 0,
    height: 32,
    flexDirection: "row",
    alignItems: "center",
    paddingLeft: theme.spacing[1],
    paddingRight: 2,
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  crumbBarEditing: { borderColor: theme.colors.accent, paddingHorizontal: theme.spacing[2] },
  crumbScroll: { flex: 1, minWidth: 0 },
  crumbContent: { alignItems: "center", gap: 2 },
  crumb: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  crumbCurrent: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
  },
  pathInput: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    outlineStyle: "none",
  } as object,
  search: { width: 200, flexShrink: 1 },
  body: { flex: 1, minHeight: 0, flexDirection: "row" },
  sidebar: {
    width: 190,
    flexGrow: 0,
    borderRightWidth: 1,
    borderRightColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  sidebarContent: { padding: theme.spacing[2] },
  sidebarHeading: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
    paddingHorizontal: theme.spacing[2],
    paddingBottom: theme.spacing[1],
  },
  sidebarHeadingSpaced: { paddingTop: theme.spacing[3] },
  place: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[2],
    paddingVertical: 6,
    borderRadius: theme.borderRadius.md,
  },
  placeHover: { backgroundColor: theme.colors.surface2 },
  placeActive: { backgroundColor: theme.colors.surface3 },
  placeLabel: { flex: 1, minWidth: 0, color: theme.colors.foreground, fontSize: theme.fontSize.sm },
  list: { flex: 1, minWidth: 0 },
  listContent: { padding: theme.spacing[2] },
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
    paddingHorizontal: theme.spacing[3],
    paddingVertical: 7,
    borderRadius: theme.borderRadius.md,
  },
  rowHover: { backgroundColor: theme.colors.surface1 },
  rowSelected: { backgroundColor: theme.colors.surface2 },
  rowTitle: { flex: 1, minWidth: 0, color: theme.colors.foreground, fontSize: theme.fontSize.base },
  newFolderInput: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    paddingVertical: 2,
    outlineStyle: "none",
  } as object,
}));
